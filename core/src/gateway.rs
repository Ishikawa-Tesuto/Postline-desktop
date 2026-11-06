use crate::locale::tr;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::{net::TcpStream, sync::mpsc, time};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::header, Message as Frame},
    MaybeTlsStream, WebSocketStream,
};

use crate::{is_unauthorized, Api, Delta, History, Session};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub enum GatewayEvent {
    Snapshot(History),
    Delta(Delta),
    Retrying(String),
    Stopped(String),
    ChannelUnavailable,
    SessionEnded,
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
    loop {
        match watch_once(&api, &session, &channel, &updates).await {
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
) -> Result<(), Failure> {
    let mut request = api
        .gateway
        .as_str()
        .into_client_request()
        .context(tr("неверный адрес шлюза", "invalid gateway address"))?;
    let mut authorization = format!("Bearer {}", api.access_token(session).await?)
        .parse::<header::HeaderValue>()
        .context(tr("неверная сессия", "invalid session"))?;
    authorization.set_sensitive(true);
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, authorization);
    let (mut socket, _) = time::timeout(Duration::from_secs(10), connect_async(request))
        .await
        .context(tr("шлюз не отвечает", "gateway timed out"))?
        .context(tr("шлюз недоступен", "gateway unavailable"))?;

    time::timeout(Duration::from_secs(10), subscribe(&mut socket, channel))
        .await
        .context(tr(
            "шлюз не подтвердил подписку",
            "gateway did not acknowledge the subscription",
        ))??;
    // Read the snapshot after subscribing. Events emitted during the HTTP request
    // are queued on the socket and applied after the snapshot.
    let history = api.history(session, channel, None).await?;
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
            _ = &mut watchdog => return Err(anyhow!(tr("шлюз перестал отвечать", "gateway stopped responding")).into()),
            _ = ping.tick() => {
                time::timeout(Duration::from_secs(5), socket.send(Frame::Ping(Vec::new().into())))
                    .await.context(tr("шлюз перестал принимать данные", "gateway stopped accepting data"))?
                    .context(tr("связь со шлюзом прервалась", "gateway connection lost"))?;
            }
            frame = socket.next() => {
                watchdog.as_mut().reset(time::Instant::now() + idle);
                if let Some(text) = text_frame(frame)? {
                    if let Ok(event) = serde_json::from_str::<Delta>(&text) {
                        if event.channel_id() == channel && updates.send(GatewayEvent::Delta(event)).await.is_err() {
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
                        tr(
                            "сервер не поддерживает подключение без канала",
                            "the server requires a channel when connecting",
                        )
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
                    .context(tr(
                        "не удалось подписаться на канал",
                        "could not subscribe to the channel",
                    ))?;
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
                    .unwrap_or(tr("подписка отклонена", "subscription rejected"));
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
            _ => Err(anyhow!(tr(
                "шлюз закрыл соединение",
                "gateway closed the connection"
            ))
            .into()),
        },
        Some(Ok(Frame::Close(None))) | None => Err(anyhow!(tr(
            "шлюз закрыл соединение",
            "gateway closed the connection"
        ))
        .into()),
        Some(Err(error)) => Err(anyhow::Error::new(error)
            .context(tr("связь со шлюзом прервалась", "gateway connection lost"))
            .into()),
        Some(Ok(_)) => Ok(None),
    }
}
