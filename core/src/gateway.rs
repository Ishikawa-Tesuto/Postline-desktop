use crate::locale::tr;
use std::{future::Future, time::{Duration, Instant}};

use anyhow::{anyhow, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::{
    net::TcpStream,
    sync::{mpsc, watch},
    time,
};
use tokio_tungstenite::{
    client_async_tls, connect_async,
    tungstenite::{client::IntoClientRequest, http::header, Message as Frame},
    MaybeTlsStream, WebSocketStream,
};

use crate::{is_unauthorized, Api, Delta, History, ReactionChange, Session};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone)]
pub enum GatewayEvent {
    Snapshot(History),
    Delta(Delta),
    ReactionChanged(ReactionChange),
    Retrying(String),
    Stopped(String),
    ChannelUnavailable,
    SessionEnded,
}

#[derive(serde::Deserialize)]
#[serde(tag = "t", content = "d")]
enum ReactionEvent {
    #[serde(rename = "MESSAGE_REACTION_ADD", alias = "MESSAGE_REACTION_REMOVE")]
    Changed(ReactionChange),
}

enum Failure {
    Retry(anyhow::Error),
    Stop(String),
    ChannelUnavailable,
    SessionEnded,
    Renew,
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        if is_unauthorized(&error) {
            Self::SessionEnded
        } else {
            Self::Retry(error)
        }
    }
}

pub async fn watch_channel(
    api: Api,
    session: Session,
    channel: String,
    updates: mpsc::Sender<GatewayEvent>,
) {
    watch_channel_measured(api, session, channel, updates, None).await;
}

/// Optional elapsed-time network timing hook. The core does not depend on
/// GPUI or on a particular telemetry backend. Only fixed phase names are sent.
pub type ChannelTiming = fn(&'static str, Instant);

async fn timed<T>(timing: Option<ChannelTiming>, name: &'static str, future: impl Future<Output = T>) -> T {
    let started = timing.map(|_| Instant::now());
    let result = future.await;
    if let (Some(report), Some(started)) = (timing, started) {
        report(name, started);
    }
    result
}

pub async fn watch_channel_measured(
    api: Api,
    session: Session,
    channel: String,
    updates: mpsc::Sender<GatewayEvent>,
    timing: Option<ChannelTiming>,
) {
    loop {
        match watch_once(&api, &session, &channel, &updates, timing).await {
            Ok(()) => return,
            Err(Failure::Stop(reason)) => {
                let _ = updates.send(GatewayEvent::Stopped(reason)).await;
                return;
            }
            Err(Failure::Renew) => {
                tokio::select! {
                    _ = updates.closed() => return,
                    _ = time::sleep(Duration::from_millis(250)) => {}
                }
                continue;
            }
            Err(Failure::SessionEnded) => {
                let _ = updates.send(GatewayEvent::SessionEnded).await;
                return;
            }
            Err(Failure::ChannelUnavailable) => {
                let _ = updates.send(GatewayEvent::ChannelUnavailable).await;
                return;
            }
            Err(Failure::Retry(error)) => {
                if updates
                    .send(GatewayEvent::Retrying(error.to_string()))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
        tokio::select! {
            _ = updates.closed() => return,
            _ = time::sleep(Duration::from_secs(3)) => {}
        }
    }
}

async fn watch_once(
    api: &Api,
    session: &Session,
    channel: &str,
    updates: &mpsc::Sender<GatewayEvent>,
    timing: Option<ChannelTiming>,
) -> Result<(), Failure> {
    let mut request = api
        .gateway
        .as_str()
        .into_client_request()
        .context(tr("errors.connection.invalid_gateway_address"))?;
    let mut authorization = format!("Bearer {}",
        timed(timing, "network.channel_access_token", api.access_token(session)).await?)
        .parse::<header::HeaderValue>()
        .context(tr("errors.connection.invalid_session"))?;
    authorization.set_sensitive(true);
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, authorization);
    let (mut socket, _) = timed(timing, "network.channel_ws_connect",
        time::timeout(Duration::from_secs(10), connect_gateway(api, request)))
        .await
        .context(tr("errors.connection.gateway_timed_out"))?
        .context(tr("errors.connection.gateway_unavailable"))?;

    timed(timing, "network.channel_subscribe",
        time::timeout(Duration::from_secs(10), subscribe(&mut socket, channel)))
        .await
        .context(tr(
            "errors.connection.gateway_did_not_acknowledge_the_subscription",
        ))??;
    // Read the snapshot after subscribing. Events emitted during the HTTP request
    // are queued on the socket and applied after the snapshot.
    let history = timed(timing, "network.channel_history_http", api.history(session, channel, None)).await?;
    if updates.send(GatewayEvent::Snapshot(history)).await.is_err() {
        return Ok(());
    }

    let mut ping = time::interval(Duration::from_secs(15));
    ping.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    let idle = Duration::from_secs(45);
    let watchdog = time::sleep(idle);
    tokio::pin!(watchdog);
    loop {
        tokio::select! {
            _ = updates.closed() => return Ok(()),
            _ = &mut watchdog => return Err(anyhow!(tr("errors.connection.gateway_stopped_responding")).into()),
            _ = ping.tick() => {
                time::timeout(Duration::from_secs(5), socket.send(Frame::Ping(Vec::new().into())))
                    .await.context(tr("errors.connection.gateway_stopped_accepting_data"))?
                    .context(tr("errors.connection.gateway_connection_lost"))?;
            }
            frame = socket.next() => {
                watchdog.as_mut().reset(time::Instant::now() + idle);
                if let Some(text) = text_frame(frame)? {
                    let event = match serde_json::from_str::<Delta>(&text) {
                        Ok(event) if event.channel_id() == channel => Some(GatewayEvent::Delta(event)),
                        Ok(_) => None,
                        Err(_) => match serde_json::from_str::<ReactionEvent>(&text) {
                            Ok(ReactionEvent::Changed(change)) if change.channel_id == channel => {
                                Some(GatewayEvent::ReactionChanged(change))
                            }
                            _ => None,
                        },
                    };
                    if let Some(event) = event {
                        if updates.send(event).await.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
}

async fn subscribe(socket: &mut Socket, channel: &str) -> Result<(), Failure> {
    let mut sent = false;
    loop {
        let Some(text) = text_frame(socket.next().await)? else {
            continue;
        };
        let Ok(event) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        match event["t"].as_str() {
            Some("READY") if !sent => {
                if !event["d"]["channelId"].is_null() {
                    return Err(Failure::Stop(
                        tr("errors.connection.the_server_requires_a_channel_when_connecting")
                            .into(),
                    ));
                }
                socket
                    .send(Frame::Text(
                        json!({
                            "op": "SUBSCRIBE",
                            "d": { "channelId": channel },
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .context(tr("errors.connection.could_not_subscribe_to_the_channel"))?;
                sent = true;
            }
            Some("SUBSCRIBED") if sent && event["d"]["channelId"].as_str() == Some(channel) => {
                return Ok(());
            }
            Some("ERROR") => {
                if matches!(event["d"]["code"].as_str(), Some("NOT_FOUND" | "FORBIDDEN")) {
                    return Err(Failure::ChannelUnavailable);
                }
                let reason = event["d"]["message"]
                    .as_str()
                    .unwrap_or(tr("errors.connection.subscription_rejected"));
                return Err(Failure::Stop(reason.to_owned()));
            }
            _ => {}
        }
    }
}

fn text_frame(
    frame: Option<Result<Frame, tokio_tungstenite::tungstenite::Error>>,
) -> Result<Option<String>, Failure> {
    match frame {
        Some(Ok(Frame::Text(text))) => Ok(Some(text.to_string())),
        Some(Ok(Frame::Close(Some(frame)))) => match u16::from(frame.code) {
            4401 => Err(Failure::SessionEnded),
            4001 => Err(Failure::Renew),
            4403 => Err(Failure::ChannelUnavailable),
            _ => Err(anyhow!(tr("errors.connection.gateway_closed_the_connection")).into()),
        },
        Some(Ok(Frame::Close(None))) | None => {
            Err(anyhow!(tr("errors.connection.gateway_closed_the_connection")).into())
        }
        Some(Err(error)) => Err(anyhow::Error::new(error)
            .context(tr("errors.connection.gateway_connection_lost"))
            .into()),
        Some(Ok(_)) => Ok(None),
    }
}

/// A gateway connection that stays open while the client is logged in,
/// independently of channel or server selection. Also receives account-wide
/// presence updates for friends and users sharing servers.
#[derive(Debug)]
pub enum PresenceEvent {
    Connected,
    InboxUpdate,
    ReadState {
        channel_id: String,
        last_read_id: u64,
    },
    Update {
        user_id: String,
        status: String,
    },
    Preference(String),
    Notification(Box<crate::MessageNotification>),
    NotificationSettings(crate::NotificationPreferences),
    DirectCall(crate::DirectCall),
    /// Server metadata changed; invalidate permission-checked HTTP projections.
    ServerState { server_id: String, scope: String },
}

pub async fn watch_presence(
    api: Api,
    session: Session,
    updates: mpsc::Sender<PresenceEvent>,
    mut idle_rx: watch::Receiver<bool>,
    mut hidden_rx: watch::Receiver<bool>,
) {
    loop {
        if updates.is_closed() {
            return;
        }
        if let Err(_error) = watch_presence_once(&api, &session, &updates, &mut idle_rx, &mut hidden_rx).await {
            // A gateway restart or temporary outage must not end the session.
        } else {
            return;
        }
        tokio::select! {
            _ = updates.closed() => return,
            _ = time::sleep(Duration::from_secs(3)) => {},
        }
    }
}

async fn watch_presence_once(
    api: &Api,
    session: &Session,
    updates: &mpsc::Sender<PresenceEvent>,
    idle_rx: &mut watch::Receiver<bool>,
    hidden_rx: &mut watch::Receiver<bool>,
) -> Result<()> {
    // Set initial visibility during the WebSocket handshake, before READY
    // publishes presence. This avoids a transient online flash on reconnect.
    let mut gateway = api.gateway.to_string();
    if *hidden_rx.borrow() {
        gateway.push(if gateway.contains('?') { '&' } else { '?' });
        gateway.push_str("background=1");
    }
    let mut request = gateway.as_str().into_client_request()?;
    let mut token =
        format!("Bearer {}", api.access_token(session).await?).parse::<header::HeaderValue>()?;
    token.set_sensitive(true);
    request.headers_mut().insert(header::AUTHORIZATION, token);
    let (mut socket, _) = time::timeout(Duration::from_secs(10), connect_gateway(api, request))
        .await
        .context(tr("errors.connection.presence_timeout"))??;

    // Wait for READY rather than counting an unauthenticated or rejected socket.
    time::timeout(Duration::from_secs(10), async {
        loop {
            match socket.next().await {
                Some(Ok(Frame::Text(text))) => {
                    let message: Value = serde_json::from_str(&text)?;
                    if message["t"] == "READY" {
                        return Ok::<(), anyhow::Error>(());
                    }
                    if message["t"] == "ERROR" {
                        return Err(anyhow!(tr("errors.connection.presence_rejected")));
                    }
                }
                Some(Ok(Frame::Close(_))) | None => {
                    return Err(anyhow!(tr("errors.connection.presence_closed")))
                }
                Some(Err(error)) => return Err(anyhow!(error)),
                _ => {}
            }
        }
    })
    .await
    .context(tr("errors.connection.presence_not_ready"))??;

    if updates.send(PresenceEvent::Connected).await.is_err() {
        return Ok(());
    }
    let initial_idle = *idle_rx.borrow();
    let initial_hidden = *hidden_rx.borrow();
    socket
        .send(Frame::Text(
            json!({
                "op": "PRESENCE_ACTIVITY", "d": { "idle": initial_idle, "hidden": initial_hidden },
            })
            .to_string()
            .into(),
        ))
        .await?;

    let mut ping = time::interval(Duration::from_secs(15));
    ping.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
    let watchdog = time::sleep(Duration::from_secs(75));
    tokio::pin!(watchdog);
    loop {
        tokio::select! {
            _ = updates.closed() => return Ok(()),
            change = idle_rx.changed() => {
                if change.is_err() { return Ok(()); }
                let now_idle = *idle_rx.borrow();
                let now_hidden = *hidden_rx.borrow();
                socket.send(Frame::Text(json!({
                    "op": "PRESENCE_ACTIVITY", "d": { "idle": now_idle, "hidden": now_hidden },
                }).to_string().into())).await?;
            }
            change = hidden_rx.changed() => {
                if change.is_err() { return Ok(()); }
                let now_idle = *idle_rx.borrow();
                let now_hidden = *hidden_rx.borrow();
                socket.send(Frame::Text(json!({
                    "op": "PRESENCE_ACTIVITY", "d": { "idle": now_idle, "hidden": now_hidden },
                }).to_string().into())).await?;
            }
            _ = &mut watchdog => return Err(anyhow!(tr("errors.connection.presence_unresponsive"))),
            _ = ping.tick() => {
                socket.send(Frame::Ping(Vec::new().into())).await?;
            }
            frame = socket.next() => {
                watchdog.as_mut().reset(time::Instant::now() + Duration::from_secs(75));
                match frame {
                    Some(Ok(Frame::Text(text))) => {
                        if let Ok(message) = serde_json::from_str::<Value>(&text) {
                            if message["t"] == "SERVER_STATE_CHANGED" {
                                if let (Some(server_id), Some(scope)) =
                                    (message["d"]["serverId"].as_str(), message["d"]["scope"].as_str())
                                {
                                    if matches!(scope, "server" | "layout" | "members" | "permissions" | "servers" | "removed" | "voice") {
                                        if updates.send(PresenceEvent::ServerState {
                                            server_id: server_id.to_owned(), scope: scope.to_owned(),
                                        }).await.is_err() { return Ok(()); }
                                    }
                                }
                            } else if message["t"] == "SERVER_MEMBER_REMOVE" {
                                if let (Some(server_id), Some(affected_id)) =
                                    (message["d"]["serverId"].as_str(), message["d"]["userId"].as_str())
                                {
                                    let scope = if affected_id == session.user.id { "removed" } else { "members" };
                                    if updates.send(PresenceEvent::ServerState {
                                        server_id: server_id.to_owned(), scope: scope.to_owned(),
                                    }).await.is_err() { return Ok(()); }
                                }
                            } else if message["t"] == "DIRECT_VOICE_CALL" {
                                if let Ok(call) = serde_json::from_value(message["d"].clone()) {
                                    if updates.send(PresenceEvent::DirectCall(call)).await.is_err() { return Ok(()); }
                                }
                            } else if message["t"] == "INBOX_UPDATE" {
                                let _ = updates.try_send(PresenceEvent::InboxUpdate);
                            } else if message["t"] == "READ_STATE_UPDATE" {
                                if let (Some(channel_id), Some(last_read_id)) = (message["d"]["channelId"].as_str(), message["d"]["lastReadMessageId"].as_str().and_then(|id| id.parse::<u64>().ok())) {
                                    if updates.send(PresenceEvent::ReadState { channel_id: channel_id.to_owned(), last_read_id }).await.is_err() { return Ok(()); }
                                }
                            } else if message["t"] == "MESSAGE_NOTIFICATION" {
                                if let Ok(event) = serde_json::from_value(message["d"].clone()) {
                                    if updates.send(PresenceEvent::Notification(Box::new(event))).await.is_err() { return Ok(()); }
                                }
                            } else if message["t"] == "NOTIFICATION_SETTINGS_UPDATE" {
                                if let Ok(settings) = serde_json::from_value(message["d"].clone()) {
                                    if updates.send(PresenceEvent::NotificationSettings(settings)).await.is_err() { return Ok(()); }
                                }
                            } else if message["t"] == "PRESENCE_SELF" {
                                if let Some(status) = message["d"]["status"].as_str() {
                                    if updates.send(PresenceEvent::Preference(status.to_owned())).await.is_err() { return Ok(()); }
                                }
                            } else if message["t"] == "PRESENCE_UPDATE" {
                                if let (Some(user_id), Some(status)) =
                                    (message["d"]["userId"].as_str(), message["d"]["status"].as_str()) {
                                    if updates.send(PresenceEvent::Update {
                                        user_id: user_id.to_owned(),
                                        status: status.to_owned(),
                                    }).await.is_err() { return Ok(()); }
                                }
                            }
                        }
                    }
                    Some(Ok(Frame::Close(_))) | None => return Err(anyhow!(tr("errors.connection.presence_closed"))),
                    Some(Err(error)) => return Err(anyhow!(error)),
                    _ => {},
                }
            }
        }
    }
}

// A WebSocket opened through tokio-tungstenite::connect_async ignores reqwest's
// proxy policy. Use the *same* proxy that was configured for HTTP requests.
async fn connect_gateway(
    api: &Api,
    request: tokio_tungstenite::tungstenite::http::Request<()>,
) -> Result<(Socket, tokio_tungstenite::tungstenite::handshake::client::Response)> {
    match &api.proxy {
        None => connect_async(request).await.context("Direct gateway connection failed"),
        Some(proxy) => {
            let stream = proxy.tunnel(&api.gateway).await?;
            client_async_tls(request, stream)
                .await.context("Gateway handshake via proxy failed")
        }
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn reaction_events_use_string_message_ids_and_both_verbs() {
        for kind in ["MESSAGE_REACTION_ADD", "MESSAGE_REACTION_REMOVE"] {
            let frame = json!({
                "t": kind,
                "d": {
                    "messageId": "9007199254740993",
                    "channelId": "channel",
                    "emoji": "👍",
                    "userId": "user"
                }
            });
            assert!(serde_json::from_value::<Delta>(frame.clone()).is_err());
            let ReactionEvent::Changed(change) = serde_json::from_value(frame).unwrap();
            assert_eq!(change.message_id, 9_007_199_254_740_993);
            assert_eq!(change.channel_id, "channel");
        }
    }
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test(flavor = "current_thread")]
    async fn network_timing_reports_only_when_enabled_and_preserves_results() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn record(name: &'static str, started: Instant) {
            assert_eq!(name, "network.test");
            assert!(started <= Instant::now());
            CALLS.fetch_add(1, Ordering::Relaxed);
        }
        assert_eq!(timed(None, "network.test", async { 42 }).await, 42);
        assert_eq!(CALLS.load(Ordering::Relaxed), 0);
        let result = timed(Some(record), "network.test", async { Err::<(), _>("failure") }).await;
        assert_eq!(result, Err("failure"));
        assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    }
}
