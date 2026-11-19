//! Native LiveKit voice. Connection state and media are kept off the GPUI UI thread.
//! A generation number discards late events from a room that has already been left.
use std::{collections::BTreeMap, time::{Duration, Instant}};

use gpui::{div, px, prelude::*, Context, IntoElement, Window};
use gpui_component::button::ButtonVariants;
use gpui_component::{Disableable, Theme};
use livekit::prelude::*;
use livekit::options::TrackPublishOptions;
use postline_core::Channel;
use tokio::sync::mpsc;

use crate::{server_icons::{action_icon, VOICE, MIC, MIC_OFF, HEADPHONES, HEADPHONES_OFF, CHAT, CALL_END}, ui::controls::Button};
use crate::appearance::layout::VOICE_DOCK_SECTION_HEIGHT;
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
    /// Updated by LiveKit's ActiveSpeakersChanged, not inferred from mute state.
    pub speaking: bool,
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
    Speakers(Vec<String>),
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
    pub connected_at: Option<Instant>,
    rosters: BTreeMap<String, Vec<Person>>,
    roster_pending: bool,
    roster_queued: bool,
    departures: BTreeMap<u64, String>,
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
            connected_at: None,
            rosters: BTreeMap::new(),
            roster_pending: false,
            roster_queued: false,
            departures: BTreeMap::new(),
            unavailable_channel_id: None,
            generation: 0,
            commands: None,
        }
    }
}

impl Voice {
    pub(super) fn clear_rosters(&mut self) {
        self.rosters.clear();
        self.roster_pending = false;
        self.roster_queued = false;
    }

    fn participants(&self, channel_id: &str) -> &[Person] {
        if self.phase == Phase::Connected && self.channel_id.as_deref() == Some(channel_id) {
            &self.people
        } else {
            self.rosters.get(channel_id).map_or(&[], Vec::as_slice)
        }
    }

    /// Preserve speaking state when LiveKit sends a name/roster update.
    fn update_people(&mut self, mut people: Vec<Person>) {
        for person in &mut people {
            person.speaking = self.people.iter().any(|previous|
                previous.id == person.id && previous.speaking);
        }
        self.people = people;
    }

    /// ActiveSpeakersChanged always supplies the complete set of speakers.
    /// A muted local microphone must never be shown as actively transmitting.
    fn update_speakers(&mut self, speakers: &[String], own_id: Option<&str>) {
        for person in &mut self.people {
            person.speaking = speakers.iter().any(|id| id == &person.id)
                && !(self.microphone_muted && own_id == Some(person.id.as_str()));
        }
    }

    pub fn leave(&mut self, own_id: Option<&str>) {
        if own_id.is_none() {
            self.departures.clear();
        } else if let (Phase::Connected, Some(channel), Some(own_id)) =
            (self.phase, self.channel_id.as_ref(), own_id)
        {
            self.departures.insert(self.generation, channel.clone());
            let mut others = std::mem::take(&mut self.people);
            others.retain(|person| person.id != own_id);
            for person in &mut others {
                person.speaking = false;
            }
            self.rosters.insert(channel.clone(), others);
            self.roster_queued |= self.roster_pending;
        }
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
        self.connected_at = None;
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
        speaking: false,
    });
    for (_, participant) in room.remote_participants() {
        let identity = participant.identity().to_string();
        let label = participant.name();
        people.insert(identity.clone(), Person {
            id: identity.clone(),
            name: if label.is_empty() { identity } else { label },
            speaking: false,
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
                Some(RoomEvent::ActiveSpeakersChanged { speakers }) => {
                    let ids = speakers.iter().map(|person| person.identity().to_string()).collect();
                    let _ = events.send(Event::Speakers(ids));
                }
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

fn format_elapsed(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let minutes = seconds / 60;
    let remainder = seconds % 60;
    if minutes < 60 {
        format!("{minutes:02}:{remainder:02}")
    } else {
        format!("{:02}:{:02}:{remainder:02}", minutes / 60, minutes % 60)
    }
}

impl Workspace {
    pub(super) fn invalidate_voice_roster(&mut self, cx: &Context<Self>) {
        if self.voice.roster_pending {
            self.voice.roster_queued = true;
        } else {
            self.refresh_voice_roster(cx);
        }
    }

    pub(super) fn refresh_voice_roster(&mut self, cx: &Context<Self>) {
        let (Some(session), Some(server)) = (self.session.clone(), self.server.as_ref()) else {
            return;
        };
        if self.voice.roster_pending || !self.channels.iter().any(Channel::is_voice) {
            return;
        }
        self.voice.roster_pending = true;
        let server_id = server.id.clone();
        let revision = self.server_revision;
        let account = self.account_revision;
        let api = self.api.clone();
        let task = self
            .runtime
            .spawn(async move { api.server_voice_roster(&session, &server_id).await });
        cx.spawn(async move |view, cx| {
            let rosters = task.await.ok().and_then(Result::ok).unwrap_or_default();
            let _ = view.update(cx, |view, cx| {
                if view.server_revision != revision || view.account_revision != account {
                    return;
                }
                view.voice.roster_pending = false;
                if std::mem::take(&mut view.voice.roster_queued) {
                    view.refresh_voice_roster(cx);
                    return;
                }
                let rosters = rosters
                    .into_iter()
                    .filter(|roster| {
                        view.channels
                            .iter()
                            .any(|channel| channel.is_voice() && channel.id == roster.channel_id)
                    })
                    .map(|roster| {
                        let own_departure = view
                            .voice
                            .departures
                            .values()
                            .any(|id| *id == roster.channel_id);
                        let own_id = view
                            .session
                            .as_ref()
                            .map(|session| session.user.id.as_str());
                        let mut people: Vec<_> = roster
                            .participants
                            .into_iter()
                            .filter(|person| {
                                !own_departure || own_id != Some(person.identity.as_str())
                            })
                            .map(|person| Person {
                                id: person.identity,
                                name: person.name,
                                speaking: false,
                            })
                            .collect();
                        people.sort_unstable_by(|left, right| left.id.cmp(&right.id));
                        (roster.channel_id, people)
                    })
                    .collect();
                if view.voice.rosters != rosters {
                    view.voice.rosters = rosters;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn join_voice_channel(&mut self, channel: Channel, window: &mut Window, cx: &mut Context<Self>) {
        if !channel.is_voice() || self.session.is_none() || self.server.is_none() {
            return;
        }
        if self.voice.channel_id.as_deref() == Some(channel.id.as_str()) {
            return;
        }
        self.voice.leave(self.session.as_ref().map(|session| session.user.id.as_str()));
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
        cx.spawn(async move |view, cx| {
            while let Some(event) = event_rx.recv().await {
                let done = matches!(event, Event::Failed(_) | Event::Unavailable | Event::Disconnected);
                let _ = view.update(cx, |view, cx| {
                    if view.voice.generation != generation {
                        if matches!(&event, Event::Disconnected)
                            && view.voice.departures.remove(&generation).is_some()
                        {
                            view.invalidate_voice_roster(cx);
                        }
                        return;
                    }
                    let own_id = view.session.as_ref().map(|session| session.user.id.as_str());
                    match event {
                        Event::Connected(people) => {
                            view.voice.phase = Phase::Connected;
                            view.voice.people = people;
                            view.voice.connected_at = Some(Instant::now());
                        }
                        Event::People(people) => view.voice.update_people(people),
                        Event::Speakers(speakers) => {
                            let own_id = view.session.as_ref().map(|session| session.user.id.as_str());
                            view.voice.update_speakers(&speakers, own_id);
                        }
                        Event::Microphone(value) => {
                            view.voice.microphone_muted = value;
                            if value {
                                if let Some(own_id) = view.session.as_ref().map(|s| s.user.id.as_str()) {
                                    if let Some(person) = view.voice.people.iter_mut().find(|p| p.id == own_id) {
                                        person.speaking = false;
                                    }
                                }
                            }
                        }
                        Event::Deafened(value) => view.voice.deafened = value,
                        Event::Unavailable => {
                            let channel_id = view.voice.channel_id.clone();
                            view.voice.leave(own_id);
                            view.voice.unavailable_channel_id = channel_id;
                            view.notice = None;
                        }
                        Event::Failed(message) => {
                            view.voice.leave(own_id);
                            let display = if message.contains("Cannot GET /rtc")
                                || message.to_ascii_lowercase().contains("<!doctype html") {
                                tr("voice.signaling_misroute").to_string()
                            } else {
                                message.lines().next().unwrap_or("").chars().take(400).collect()
                            };
                            view.notice = Some(crate::locale::tf!("voice.connect_error", error = display));
                        }
                        Event::Disconnected => {
                            view.voice.leave(own_id);
                            view.voice.departures.remove(&generation);
                            view.invalidate_voice_roster(cx);
                        }
                    }
                    cx.notify();
                });
                if done { break; }
            }
        }).detach();
        // Keep the elapsed-time label current while this specific connection lives.
        // A new room, sign-out, or a failed connection invalidates the generation.
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            loop {
                executor.timer(Duration::from_secs(1)).await;
                let active = view.update_in(cx, |view, _, cx| {
                    if view.voice.generation != generation || view.voice.phase == Phase::Disconnected {
                        return false;
                    }
                    if view.voice.phase == Phase::Connected {
                        cx.notify();
                    }
                    true
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        }).detach();
        cx.notify();
    }

    pub(super) fn leave_voice(&mut self, cx: &mut Context<Self>) {
        self.voice.leave(self.session.as_ref().map(|session| session.user.id.as_str()));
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

    pub(super) fn voice_dock_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let connected = self.voice.phase == Phase::Connected;
        let elapsed = if connected {
            self.voice
                .connected_at
                .map(|started| format_elapsed(started.elapsed()))
        } else {
            None
        };
        let status = if connected {
            tr("voice.connected")
        } else {
            tr("app.connecting")
        };
        let mic_icon = if self.voice.microphone_muted {
            MIC_OFF
        } else {
            MIC
        };
        let audio_icon = if self.voice.deafened {
            HEADPHONES_OFF
        } else {
            HEADPHONES
        };
        let button = |id| {
            Button::new(id)
                .compact()
                .ghost()
                .flex_1()
                .min_w(px(0.0))
                .h(px(32.0))
                .p_0()
                .justify_center()
        };
        div()
            .id("voice-dock-section")
            .w_full()
            .h(px(VOICE_DOCK_SECTION_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .p_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(28.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .bg(colors.list_active)
                            .child(action_icon(VOICE).size(px(18.0))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_xs()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(status),
                                    )
                                    .when_some(elapsed, |row, elapsed| {
                                        row.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(colors.muted_foreground)
                                                .child(elapsed),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .truncate()
                                    .child(self.voice.channel_name.clone().unwrap_or_default()),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        button("voice-global-microphone")
                            .disabled(!connected)
                            .tooltip(if self.voice.microphone_muted {
                                tr("voice.microphone_off")
                            } else {
                                tr("voice.microphone_on")
                            })
                            .child(action_icon(mic_icon).size(px(18.0)))
                            .on_click(
                                cx.listener(|view, _, _, cx| view.toggle_voice_microphone(cx)),
                            ),
                    )
                    .child(
                        button("voice-global-sound")
                            .disabled(!connected)
                            .tooltip(if self.voice.deafened {
                                tr("voice.sound_off")
                            } else {
                                tr("voice.sound_on")
                            })
                            .child(action_icon(audio_icon).size(px(18.0)))
                            .on_click(cx.listener(|view, _, _, cx| view.toggle_voice_deafen(cx))),
                    )
                    .child(
                        button("voice-global-chat")
                            .disabled(
                                !connected
                                    || self
                                        .voice
                                        .channel
                                        .as_ref()
                                        .and_then(|channel| channel.linked_text_channel_id.as_ref())
                                        .is_none(),
                            )
                            .tooltip(tr("voice.chat_toggle"))
                            .child(action_icon(CHAT).size(px(18.0)))
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(room) = view.voice.channel.clone() {
                                    view.toggle_floating_voice_chat(room, window, cx);
                                }
                            })),
                    )
                    .child(
                        button("voice-global-disconnect")
                            .tooltip(tr("voice.disconnect"))
                            .child(action_icon(CALL_END).size(px(18.0)))
                            .on_click(cx.listener(|view, _, _, cx| view.leave_voice(cx))),
                    ),
            )
    }

    pub(super) fn voice_people(
        &self,
        channel_id: &str,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let people = self.voice.participants(channel_id);
        if people.is_empty() {
            return None;
        }
        let theme = Theme::global(cx);
        let colors = theme.colors;
        Some(
            div()
                .flex()
                .flex_col()
                .pl(px(32.))
                .pr_1()
                .pb_1()
                .children(people.iter().map(|person| {
                    let id = person.id.clone();
                    let name = self.authors.get(&person.id).unwrap_or(&person.name);
                    let source = self.author_avatar_source(&person.id, None);
                    Button::new(gpui::SharedString::from(format!(
                        "voice-person-{channel_id}-{id}"
                    )))
                    .ghost()
                    .row()
                    .w_full()
                    .h(px(30.))
                    .min_h(px(0.))
                    .px_1()
                    .py_0()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .min_w(px(0.))
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .rounded(super::people::portrait_radius(px(26.), cx))
                                    .border_2()
                                    .border_color(if person.speaking {
                                        colors.ring
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .child(self.person_avatar(
                                        name,
                                        source,
                                        px(22.),
                                        cx.weak_entity(),
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .truncate()
                                    .child(name.clone()),
                            ),
                    )
                    .on_click(cx.listener(move |view, event, window, cx| {
                        view.show_voice_person_profile(
                            id.clone(),
                            super::controls::menu_position(event).y,
                            window,
                            cx,
                        );
                    }))
                })),
        )
    }

    fn show_voice_person_profile(
        &mut self,
        user: String,
        y: gpui::Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use super::panels::{PanelLayout, RAIL_WIDTH};
        use crate::appearance::{
            themes::{Side, ThemeLibrary},
            Panel,
        };

        let width = f32::from(window.viewport_size().width);
        let layout = PanelLayout::for_window(
            width,
            self.panel_widths(cx),
            Panel::Channels,
            self.members_visible(window, cx),
        );
        let edge = RAIL_WIDTH + layout.left + 8.;
        let (x, corner) = match ThemeLibrary::layout(cx).positions.navigation {
            Side::Left => (edge, gpui::Corner::TopLeft),
            Side::Right => (width - edge, gpui::Corner::TopRight),
        };
        let max_width = px((width - edge - 8.).max(0.));
        self.show_mini_profile_anchored(
            user,
            gpui::point(px(x), y),
            corner,
            Some(max_width),
            window,
            cx,
        );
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
    fn elapsed_time_format_is_stable() {
        assert_eq!(format_elapsed(Duration::from_secs(0)), "00:00");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "01:05");
        assert_eq!(format_elapsed(Duration::from_secs(3661)), "01:01:01");
    }
    #[test]
    fn live_people_override_the_preview_only_for_the_connected_room() {
        let mut voice = Voice::default();
        let person = Person {
            id: "remote".into(),
            name: "Remote".into(),
            speaking: false,
        };
        voice.rosters.insert("one".into(), vec![person.clone()]);
        voice.rosters.insert("two".into(), vec![person.clone()]);
        assert_eq!(voice.participants("one"), &[person.clone()]);

        voice.phase = Phase::Connected;
        voice.channel_id = Some("one".into());
        voice.people.push(Person {
            speaking: true,
            ..person
        });
        assert!(voice.participants("one")[0].speaking);
        assert!(!voice.participants("two")[0].speaking);

        voice.clear_rosters();
        assert!(voice.participants("one")[0].speaking);
        assert!(voice.participants("two").is_empty());
    }
    #[test]
    fn leaving_replaces_the_cached_room_with_the_remaining_live_people() {
        let own = Person {
            id: "own".into(),
            name: "Own".into(),
            speaking: true,
        };
        let remote = Person {
            id: "remote".into(),
            name: "Remote".into(),
            speaking: true,
        };
        let mut voice = Voice::default();
        voice.rosters.insert("room".into(), vec![own.clone()]);
        voice.phase = Phase::Connected;
        voice.channel_id = Some("room".into());
        voice.people = vec![own, remote];
        voice.roster_pending = true;
        let generation = voice.generation;

        voice.leave(Some("own"));

        let people = voice.participants("room");
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].id, "remote");
        assert!(!people[0].speaking);
        assert_eq!(
            voice.departures.get(&generation).map(String::as_str),
            Some("room")
        );
        assert!(voice.roster_queued);
    }
    #[test]
    fn speaking_state_tracks_the_complete_livekit_set() {
        let mut voice = Voice::default();
        voice.people = vec![
            Person { id: "own".into(), name: "Own".into(), speaking: false },
            Person { id: "remote".into(), name: "Remote".into(), speaking: false },
        ];
        // The local microphone is muted by default; only the remote may light up.
        voice.update_speakers(&["own".into(), "remote".into()], Some("own"));
        assert!(!voice.people[0].speaking);
        assert!(voice.people[1].speaking);
        voice.update_people(vec![
            Person { id: "own".into(), name: "Renamed".into(), speaking: false },
            Person { id: "remote".into(), name: "Remote".into(), speaking: false },
        ]);
        assert!(voice.people[1].speaking, "roster refresh preserves active speech");
        voice.microphone_muted = false;
        voice.update_speakers(&["own".into()], Some("own"));
        assert!(voice.people[0].speaking);
        assert!(!voice.people[1].speaking, "removed speakers must turn off");
        voice.update_speakers(&[], Some("own"));
        assert!(voice.people.iter().all(|person| !person.speaking));
        voice.leave(None);
        assert!(voice.people.is_empty());
    }
    #[test]
    fn leaving_clears_state() {
        let mut voice = Voice::default();
        voice.channel_id = Some("one".into());
        voice.phase = Phase::Connecting;
        voice.unavailable_channel_id = Some("one".into());
        voice.leave(None);
        assert_eq!(voice.phase, Phase::Disconnected);
        assert_eq!(voice.channel_id, None);
        assert!(voice.unavailable_channel_id.is_none());
        assert!(voice.microphone_muted);
        assert!(voice.connected_at.is_none());
    }
}
