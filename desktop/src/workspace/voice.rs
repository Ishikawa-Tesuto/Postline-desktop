//! Native LiveKit voice. Connection state and media are kept off the GPUI UI thread.
//! A generation number discards late events from a room that has already been left.
use std::collections::BTreeMap;

use gpui::{div, px, prelude::*, Context, IntoElement, Window};
use gpui_component::button::ButtonVariants;
use gpui_component::{Disableable, Theme};
use livekit::prelude::*;
use livekit::options::TrackPublishOptions;
use postline_core::Channel;
use tokio::sync::mpsc;

use crate::ui::controls::Button;
use crate::locale::tr;
use super::Workspace;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    Disconnected,
    Connecting,
    Connected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Person {
    pub id: String,
    pub name: String,
}

#[derive(Debug)]
pub(super) enum Command {
    Leave,
    Microphone(bool),
    Deafened(bool),
}

#[derive(Debug)]
enum Event {
    Connected(Vec<Person>),
    People(Vec<Person>),
    Microphone(bool),
    Deafened(bool),
    Failed(String),
    Unavailable,
    Disconnected,
}

pub(super) struct Voice {
    pub phase: Phase,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub channel: Option<Channel>,
    pub people: Vec<Person>,
    pub microphone_muted: bool,
    pub deafened: bool,
    // Only used to show a persistent informational banner in the voice room.
    // This is not an active voice connection and must not create a call overlay.
    pub unavailable_channel_id: Option<String>,
    generation: u64,
    commands: Option<mpsc::UnboundedSender<Command>>,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            phase: Phase::Disconnected,
            channel_id: None,
            channel_name: None,
            channel: None,
            people: Vec::new(),
            microphone_muted: true, // Avoid broadcasting unexpectedly on join.
            deafened: false,
            unavailable_channel_id: None,
            generation: 0,
            commands: None,
        }
    }
}

impl Voice {
    pub fn leave(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(commands) = self.commands.take() {
            let _ = commands.send(Command::Leave);
        }
        self.phase = Phase::Disconnected;
        self.channel_id = None;
        self.channel_name = None;
        self.channel = None;
        self.people.clear();
        self.microphone_muted = true;
        self.deafened = false;
        self.unavailable_channel_id = None;
    }
}

fn list_people(room: &Room) -> Vec<Person> {
    let mut people = BTreeMap::new();
    let local = room.local_participant();
    let local_id = local.identity().to_string();
    let local_name = local.name();
    people.insert(local_id.clone(), Person {
        id: local_id.clone(),
        name: if local_name.is_empty() { local_id } else { local_name },
    });
    for (_, participant) in room.remote_participants() {
        let identity = participant.identity().to_string();
        let label = participant.name();
        people.insert(identity.clone(), Person {
            id: identity.clone(),
            name: if label.is_empty() { identity } else { label },
        });
    }
    people.into_values().collect()
}

fn set_remote_subscriptions(room: &Room, enabled: bool) {
    for (_, participant) in room.remote_participants() {
        for (_, publication) in participant.track_publications() {
            publication.set_subscribed(enabled);
        }
    }
}

fn ws_address(address: &str) -> String {
    if let Some(host) = address.strip_prefix("https://") {
        format!("wss://{host}")
    } else if let Some(host) = address.strip_prefix("http://") {
        format!("ws://{host}")
    } else {
        address.to_string()
    }
}

async fn until_leave(commands: &mut mpsc::UnboundedReceiver<Command>) {
    while let Some(command) = commands.recv().await {
        if matches!(command, Command::Leave) {
            break;
        }
    }
}

async fn run_room(
    api: postline_core::Api,
    session: postline_core::Session,
    channel_id: String,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<Event>,
) {
    // Preflight: when the VDS is in text-only mode, never start WebRTC.
    let status = tokio::select! {
        result = api.voice_status(&session) => result,
        _ = until_leave(&mut commands) => return,
    };
    match status {
        Ok(status) if !status.enabled => {
            let _ = events.send(Event::Unavailable);
            return;
        }
        Ok(_) => {},
        Err(error) => {
            let _ = events.send(Event::Failed(error.to_string()));
            return;
        }
    }
    let join = tokio::select! {
        result = api.join_voice(&session, &channel_id) => result,
        _ = until_leave(&mut commands) => return,
    };
    let join = match join {
        Ok(join) => join,
        Err(error) => {
            // A deployment may be disabled between preflight and token minting.
            let event = if postline_core::auth_error_code(&error) == Some("voice_temporarily_unavailable") {
                Event::Unavailable
            } else {
                Event::Failed(error.to_string())
            };
            let _ = events.send(event);
            return;
        }
    };
    let address = ws_address(&join.url);
    let connect = tokio::select! {
        result = Room::connect(&address, &join.token, RoomOptions::default()) => result,
        _ = until_leave(&mut commands) => return,
    };
    let (room, mut room_events) = match connect {
        Ok(connection) => connection,
        Err(error) => { let _ = events.send(Event::Failed(error.to_string())); return; }
    };

    // PlatformAudio uses the operating system's microphone AND speaker devices.
    // Native WebRTC playout handles remote subscribed audio automatically.
    let audio = match PlatformAudio::new() {
        Ok(audio) => audio,
        Err(error) => {
            let _ = events.send(Event::Failed(crate::locale::tf!("voice.audio_device_error", error = error)));
            let _ = room.close().await;
            return;
        }
    };
    let microphone = LocalAudioTrack::create_audio_track("microphone", audio.rtc_source());
    microphone.mute();
    if let Err(error) = room.local_participant()
        .publish_track(
            LocalTrack::Audio(microphone.clone()),
            TrackPublishOptions { source: TrackSource::Microphone, ..Default::default() },
        ).await
    {
        let _ = events.send(Event::Failed(crate::locale::tf!("voice.microphone_error", error = error)));
        let _ = room.close().await;
        return;
    }

    let _ = events.send(Event::Connected(list_people(&room)));
    let mut deafened = false;
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Leave) | None => break,
                Some(Command::Microphone(muted)) => {
                    if muted { microphone.mute(); } else { microphone.unmute(); }
                    let _ = events.send(Event::Microphone(muted));
                }
                Some(Command::Deafened(value)) => {
                    deafened = value;
                    set_remote_subscriptions(&room, !deafened);
                    let _ = events.send(Event::Deafened(deafened));
                }
            },
            event = room_events.recv() => match event {
                Some(RoomEvent::ParticipantConnected(_))
                | Some(RoomEvent::ParticipantDisconnected(_))
                | Some(RoomEvent::ParticipantNameChanged { .. })
                | Some(RoomEvent::ParticipantsUpdated { .. }) => {
                    let _ = events.send(Event::People(list_people(&room)));
                }
                Some(RoomEvent::TrackPublished { publication, .. }) if deafened => {
                    publication.set_subscribed(false);
                }
                Some(RoomEvent::Disconnected { .. }) | None => break,
                _ => {},
            },
        }
    }
    microphone.mute();
    let _ = room.close().await;
    drop(audio);
    let _ = events.send(Event::Disconnected);
}

impl Workspace {
    pub(super) fn join_voice_channel(&mut self, channel: Channel, window: &mut Window, cx: &mut Context<Self>) {
        if !channel.is_voice() || self.session.is_none() || self.server.is_none() {
            return;
        }
        if self.voice.channel_id.as_deref() == Some(channel.id.as_str()) {
            return;
        }
        self.voice.leave();
        self.voice.phase = Phase::Connecting;
        self.voice.channel_name = Some(channel.name.clone());
        self.voice.channel = Some(channel.clone());
        self.voice.channel_id = Some(channel.id.clone());
        let generation = self.voice.generation;
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        self.voice.commands = Some(command_tx);
        self.runtime.spawn(run_room(
            self.api.clone(),
            self.session.clone().expect("voice requires a session"),
            channel.id,
            command_rx,
            event_tx,
        ));
        cx.spawn_in(window, async move |view, cx| {
            while let Some(event) = event_rx.recv().await {
                let done = matches!(event, Event::Failed(_) | Event::Unavailable | Event::Disconnected);
                let _ = view.update_in(cx, |view, _, cx| {
                    if view.voice.generation != generation {
                        return;
                    }
                    match event {
                        Event::Connected(people) => {
                            view.voice.phase = Phase::Connected;
                            view.voice.people = people;
                        }
                        Event::People(people) => view.voice.people = people,
                        Event::Microphone(value) => view.voice.microphone_muted = value,
                        Event::Deafened(value) => view.voice.deafened = value,
                        Event::Unavailable => {
                            let channel_id = view.voice.channel_id.clone();
                            view.voice.leave();
                            view.voice.unavailable_channel_id = channel_id;
                            view.notice = None;
                        }
                        Event::Failed(message) => {
                            view.voice.leave();
                            let display = if message.contains("Cannot GET /rtc")
                                || message.to_ascii_lowercase().contains("<!doctype html") {
                                tr("voice.signaling_misroute").to_string()
                            } else {
                                message.lines().next().unwrap_or("").chars().take(400).collect()
                            };
                            view.notice = Some(crate::locale::tf!("voice.connect_error", error = display));
                        }
                        Event::Disconnected => view.voice.leave(),
                    }
                    cx.notify();
                });
                if done { break; }
            }
        }).detach();
        cx.notify();
    }

    pub(super) fn leave_voice(&mut self, cx: &mut Context<Self>) {
        self.voice.leave();
        cx.notify();
    }

    pub(super) fn toggle_voice_microphone(&mut self, cx: &mut Context<Self>) {
        if self.voice.phase != Phase::Connected { return; }
        if let Some(commands) = &self.voice.commands {
            let _ = commands.send(Command::Microphone(!self.voice.microphone_muted));
        }
        // Await confirmation from native SDK before changing the button state.
        cx.notify();
    }

    pub(super) fn toggle_voice_deafen(&mut self, cx: &mut Context<Self>) {
        if self.voice.phase != Phase::Connected { return; }
        if let Some(commands) = &self.voice.commands {
            let _ = commands.send(Command::Deafened(!self.voice.deafened));
        }
        cx.notify();
    }

    /// Compact call overlay modeled after a voice status card: always available
    /// when browsing other text channels, other servers, or direct messages.
    pub(super) fn floating_voice_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let channel_name = self.voice.channel_name.clone().unwrap_or_default();
        let connected = self.voice.phase == Phase::Connected;
        let people_count = self.voice.people.len();
        div()
            .id("voice-global-call-card")
            .absolute()
            .top(px(52.0))
            .right(px(12.0))
            .w(px(320.0))
            .flex().flex_col().gap_2().p_3()
            .rounded(theme.radius_lg)
            .border_1().border_color(colors.border)
            .bg(colors.sidebar)
            .shadow_lg().occlude()
            .child(div().flex().flex_col().gap_1()
                .child(div().text_xs().text_color(colors.muted_foreground)
                    .child(if connected { tr("voice.connected") } else { tr("voice.connecting") }))
                .child(div().flex().justify_between().items_center()
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).truncate()
                        .child(channel_name))
                    .child(div().text_xs().text_color(colors.muted_foreground)
                        .child(format!("{}: {}", tr("voice.participants"), people_count)))))
            .child(div().flex().flex_wrap().gap_1().items_center()
                .child(Button::new("voice-global-microphone").compact()
                    .disabled(!connected)
                    .label(if self.voice.microphone_muted { tr("voice.microphone_off") } else { tr("voice.microphone_on") })
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_voice_microphone(cx))))
                .child(Button::new("voice-global-sound").compact()
                    .disabled(!connected)
                    .label(if self.voice.deafened { tr("voice.sound_off") } else { tr("voice.sound_on") })
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_voice_deafen(cx))))
                .child(Button::new("voice-global-chat").compact().ghost()
                    .label(tr("voice.chat_toggle"))
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(room) = view.voice.channel.clone() {
                            view.toggle_floating_voice_chat(room, window, cx);
                        }
                    })))
                .child(Button::new("voice-global-disconnect").compact().ghost()
                    .label(tr("voice.disconnect"))
                    .on_click(cx.listener(|view, _, _, cx| view.leave_voice(cx)))))
    }

    pub(super) fn voice_people(&self, channel_id: &str, cx: &Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let mut list = div().flex().flex_col().pl(px(36.)).pb_1().gap_1();
        if self.voice.phase == Phase::Connected && self.voice.channel_id.as_deref() == Some(channel_id) {
            for person in &self.voice.people {
                list = list.child(
                    div().text_xs().text_color(colors.muted_foreground).truncate()
                        .child(person.name.clone()),
                );
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn urls_are_websockets() {
        assert_eq!(ws_address("https://postline.example/rtc"), "wss://postline.example/rtc");
        assert_eq!(ws_address("ws://localhost:7880"), "ws://localhost:7880");
    }
    #[test]
    fn leaving_clears_state() {
        let mut voice = Voice::default();
        voice.channel_id = Some("one".into());
        voice.phase = Phase::Connecting;
        voice.unavailable_channel_id = Some("one".into());
        voice.leave();
        assert_eq!(voice.phase, Phase::Disconnected);
        assert_eq!(voice.channel_id, None);
        assert!(voice.unavailable_channel_id.is_none());
        assert!(voice.microphone_muted);
    }
}
