//! Native LiveKit voice. Connection state and media are kept off the GPUI UI thread.
//! A generation number discards late events from a room that has already been left.
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc, time::{Duration, Instant}};

use gpui::{div, px, prelude::*, Context, IntoElement, Window};
use gpui_component::button::ButtonVariants;
use gpui_component::{Disableable, Selectable, Theme};
use livekit::prelude::*;
use livekit::webrtc::stats::RtcStats;
use postline_core::Channel;
use tokio::sync::{mpsc, Mutex};

use crate::{server_icons::{action_icon, VOICE, MIC, MIC_OFF, HEADPHONES, HEADPHONES_OFF, CHAT, CALL_END}, ui::controls::Button};
use crate::appearance::layout::VOICE_DOCK_SECTION_HEIGHT;
use crate::locale::tr;
use super::Workspace;

mod activity;
mod cues;
mod microphone_test;
use cues::Cue;
mod settings;
mod stage;
mod screen_audio;
#[cfg(target_os = "windows")]
mod screen_audio_windows;
pub(super) mod video;
use settings::{
    AudioDevices, AudioPreferences, AudioRoutes, DeviceChange, MicProcessing, RouteUpdate,
    VoiceSettings, VoiceEncoding, playback_gain, input_level_percent,
};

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
    pub speaking: bool,
    pub microphone_muted: bool,
    pub screen_sharing: bool,
}

pub(super) fn speaking_avatar(
    avatar: super::people::PersonAvatar,
    size: gpui::Pixels,
    speaking: bool,
    cx: &gpui::App,
) -> gpui::Div {
    div().flex_shrink_0()
        .rounded(super::people::portrait_radius(size + px(4.), cx))
        .border_2()
        .border_color(if speaking { Theme::global(cx).colors.ring } else { gpui::transparent_black() })
        .child(avatar)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VolumeKind {
    Microphone,
    Screen,
}

#[derive(Debug)]
enum Command {
    Leave,
    StartVideo(video::Kind, Option<video::ScreenTarget>, Option<video::CameraGate>),
    StopVideo(video::Kind),
    Microphone(bool),
    Deafened(bool),
    MuteParticipant { id: String, muted: bool },
    ParticipantVolume { id: String, kind: VolumeKind, percent: u8 },
    OutputVolume(u8),
    SpeechThreshold(i8),
    RefreshDevices,
    ChangeDevice(DeviceChange),
    ChangeProcessing(MicProcessing),
}

#[derive(Debug)]
enum Event {
    Connected { people: Vec<Person>, devices: AudioDevices, routes: AudioRoutes, warnings: [Option<String>; 2], encoding: VoiceEncoding },
    InputLevel(Option<u8>),
    Network(Option<NetworkSample>),
    ConnectionQuality(ConnectionQuality),
    Reconnecting(bool),
    People(Vec<Person>),
    Speakers(Vec<String>),
    LocalSpeaking(bool),
    Deafened(bool),
    Devices(AudioDevices),
    DeviceChanged(DeviceChange, Result<RouteUpdate, String>),
    ProcessingChanged(Result<MicProcessing, String>),
    Failed(String),
    Unavailable,
    Disconnected,
    VideoStatus(video::Kind, bool, Option<String>),
    VideoSubscribed(String, video::FeedInfo, tokio::sync::watch::Receiver<Option<Arc<gpui::RenderImage>>>),
    VideoUnsubscribed(String),
}

pub(super) struct Voice {
    pub phase: Phase,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub channel: Option<Channel>,
    pub people: Vec<Person>,
    video_active: BTreeSet<video::Kind>,
    video_pending: BTreeSet<video::Kind>,
    video_feeds: BTreeMap<String, gpui::Entity<video::Feed>>,
    video_readers: BTreeMap<String, gpui::Task<()>>,
    pub(super) video_error: Option<String>,
    network: Option<NetworkSample>,
    pins: BTreeSet<stage::Pin>,
    mini: stage::MiniVideo,
    stage_scroll: gpui::ScrollHandle,
    stream_view: Option<stage::StreamView>,
    stream_fullscreen_restore_until: Option<Instant>,
    banners: BTreeMap<String, Option<Arc<gpui::RenderImage>>>,
    muted_participants: BTreeSet<String>,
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
    settings: VoiceSettings,
    audio_session: Arc<Mutex<()>>,
    cue_playback: cues::CuePlayback,
    ring_playback: Option<tokio::task::AbortHandle>,
}

impl Default for Voice {
    fn default() -> Self {
        Self {
            phase: Phase::Disconnected,
            channel_id: None,
            channel_name: None,
            channel: None,
            people: Vec::new(),
            video_active: BTreeSet::new(),
            video_pending: BTreeSet::new(),
            video_feeds: BTreeMap::new(),
            video_readers: BTreeMap::new(),
            video_error: None,
            network: None,
            pins: Default::default(),
            mini: Default::default(),
            stage_scroll: gpui::ScrollHandle::default(),
            stream_view: None,
            stream_fullscreen_restore_until: None,
            banners: BTreeMap::new(),
            muted_participants: BTreeSet::new(),
            microphone_muted: true,
            deafened: false,
            connected_at: None,
            rosters: BTreeMap::new(),
            roster_pending: false,
            roster_queued: false,
            departures: BTreeMap::new(),
            unavailable_channel_id: None,
            generation: 0,
            commands: None,
            settings: VoiceSettings::default(),
            audio_session: Arc::default(),
            cue_playback: cues::CuePlayback::default(),
            ring_playback: None,
        }
    }
}

impl Voice {
    pub(super) fn obs_voice_state(&self, own_id: Option<&str>) -> crate::obs_rpc::VoiceState {
        let connected = self.phase == Phase::Connected && !self.settings.reconnecting;
        let muted = !connected || self.microphone_muted;
        let speaking = !muted && self.people.iter()
            .any(|person| Some(person.id.as_str()) == own_id && person.speaking);
        crate::obs_rpc::VoiceState { connected, speaking, muted, deafened: connected && self.deafened }
    }

    pub(super) fn new() -> Self {
        Self { settings: VoiceSettings::load(), ..Self::default() }
    }

    pub(super) fn clear_rosters(&mut self) {
        self.rosters.clear();
        self.roster_pending = false;
        self.roster_queued = false;
    }

    fn sound_muted_for(&self, id: &str, own: bool) -> bool {
        (own && self.deafened) || self.muted_participants.contains(id)
    }

    fn person_is_live(&self, channel_id: &str, person: &Person, own: bool) -> bool {
        self.phase == Phase::Connected && self.channel_id.as_deref() == Some(channel_id)
            && if own { self.video_active.contains(&video::Kind::Screen) } else { person.screen_sharing }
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
                previous.id == person.id && previous.speaking && !person.microphone_muted);
        }
        self.pins.retain(|pin| match pin {
            stage::Pin::Person(id) => people.iter().any(|person| &person.id == id),
            stage::Pin::Screen(_) => true,
        });
        self.people = people;
    }

    /// LiveKit supplies the complete remote speaker set. Own speech is read from
    /// the local microphone independently of the room's active-speaker events.
    fn update_speakers(&mut self, speakers: &[String], own_id: Option<&str>) -> bool {
        let mut changed = false;
        for person in &mut self.people {
            if own_id == Some(person.id.as_str()) {
                continue;
            }
            let speaking = !person.microphone_muted && speakers.contains(&person.id);
            changed |= person.speaking != speaking;
            person.speaking = speaking;
        }
        changed
    }

    fn update_local_speaking(&mut self, own_id: Option<&str>, speaking: bool) -> bool {
        let speaking = speaking && !self.microphone_muted;
        let Some(person) = self.people.iter_mut().find(|person| own_id == Some(person.id.as_str())) else {
            return false;
        };
        let changed = person.speaking != speaking;
        person.speaking = speaking;
        changed
    }

    pub fn leave(&mut self, own_id: Option<&str>) {
        self.settings.microphone_test.clear();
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
                person.screen_sharing = false; // roster endpoint has no publication state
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
        self.network = None;
        self.pins.clear();
        self.mini = Default::default();
        self.video_active.clear();
        self.video_pending.clear();
        self.video_readers.clear();
        self.video_feeds.clear();
        self.video_error = None;
        self.stage_scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.banners.clear();
        self.muted_participants.clear();
        self.microphone_muted = true;
        self.deafened = false;
        self.settings.refreshing = false;
        self.settings.switching = false;
        self.settings.applying_processing = false;
        self.settings.routes = AudioRoutes::default();
        self.settings.deferred_default = [false; 2];
        self.settings.warnings = [None, None];
        self.settings.active_encoding = None;
        self.settings.input_level = None;
        self.settings.connection_quality = None;
        self.settings.reconnecting = false;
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
        microphone_muted: false,
        screen_sharing: false,
    });
    for (_, participant) in room.remote_participants() {
        let identity = participant.identity().to_string();
        let label = participant.name();
        let publications = participant.track_publications();
        let mut microphones = publications.values().filter(|track| track.source() == TrackSource::Microphone);
        let microphone_muted = microphones.next().is_some_and(|first| {
            first.is_muted() && microphones.all(|track| track.is_muted())
        });
        people.insert(identity.clone(), Person {
            id: identity.clone(),
            name: if label.is_empty() { identity } else { label },
            speaking: false,
            microphone_muted,
            screen_sharing: publications.values().any(|track|
                track.source() == TrackSource::Screenshare && !track.is_muted()),
        });
    }
    people.into_values().collect()
}

fn set_remote_subscriptions(room: &Room, deafened: bool, muted: &BTreeSet<String>) {
    for (identity, participant) in room.remote_participants() {
        let locally_muted = muted.contains(identity.as_str());
        for (_, publication) in participant.track_publications() {
            let subscribe = !(publication.kind() == TrackKind::Audio && (deafened || locally_muted));
            if subscribe != publication.is_desired() {
                publication.set_subscribed(subscribe);
            }
        }
    }
}

fn remote_audio_gain(source: TrackSource, mic: u8, screen: u8, output: u8) -> Option<f64> {
    match source {
        TrackSource::Microphone => Some(playback_gain(mic, output)),
        TrackSource::ScreenshareAudio => Some(playback_gain(screen, output)),
        _ => None,
    }
}

fn apply_participant_volume(participant: &RemoteParticipant, mic: u8, screen: u8, output: u8) {
    for (_, publication) in participant.track_publications() {
        let Some(gain) = remote_audio_gain(publication.source(), mic, screen, output) else { continue; };
        if let Some(RemoteTrack::Audio(track)) = publication.track() {
            track.rtc_track().set_volume(gain);
        }
    }
}

fn apply_room_volume(room: &Room, volumes: &BTreeMap<String, u8>, screen_volumes: &BTreeMap<String, u8>,
    output: u8, deafened: bool, muted: &BTreeSet<String>) {
    for (identity, participant) in room.remote_participants() {
        let id = identity.as_str();
        let output = if deafened || muted.contains(id) { 0 } else { output };
        apply_participant_volume(&participant, volumes.get(id).copied().unwrap_or(100),
            screen_volumes.get(id).copied().unwrap_or(100), output);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NetworkSample {
    rtt_ms: u32,
    loss_tenths: u16,
}

impl NetworkSample {
    fn new(seconds: f64, fraction: f64, measurements: u64) -> Option<Self> {
        if measurements == 0 || !seconds.is_finite() || seconds < 0. || !(0. ..=1.).contains(&fraction) {
            return None;
        }
        Some(Self {
            rtt_ms: (seconds * 1000.).round() as u32,
            loss_tenths: (fraction * 1000.).round() as u16,
        })
    }

    fn label(self) -> String {
        crate::locale::tf!("voice.network", rtt = self.rtt_ms, loss = format!("{:.1}", self.loss_tenths as f32 / 10.))
    }
}

async fn microphone_stats(microphone: &LocalAudioTrack) -> (Option<f64>, Option<NetworkSample>) {
    let mut level = None;
    let mut sample = None;
    if let Ok(Ok(reports)) = tokio::time::timeout(activity::SAMPLE_INTERVAL, microphone.get_stats()).await {
        for report in reports {
            match report {
                RtcStats::MediaSource(source) if source.source.kind == "audio" => level = Some(source.audio.audio_level),
                RtcStats::RemoteInboundRtp(remote) if remote.stream.kind == "audio" => {
                    let stats = remote.remote_inbound;
                    sample = NetworkSample::new(stats.round_trip_time, stats.fraction_lost, stats.round_trip_time_measurements);
                }
                _ => {}
            }
        }
    }
    (level, sample)
}

#[test]
fn network_sample_requires_measurements_and_converts_units() {
    assert_eq!(NetworkSample::new(0.041, 0.023, 1), Some(NetworkSample { rtt_ms: 41, loss_tenths: 23 }));
    assert_eq!(NetworkSample::new(0., 0., 0), None);
    assert_eq!(NetworkSample::new(f64::NAN, 0., 1), None);
    assert_eq!(NetworkSample::new(0.02, 2., 1), None);
}

fn clear_local_activity(
    activity: &mut activity::Activity,
    local_speaking: &mut bool,
    events: &mpsc::UnboundedSender<Event>,
) {
    activity.reset();
    let _ = events.send(Event::InputLevel(None));
    if std::mem::take(local_speaking) {
        let _ = events.send(Event::LocalSpeaking(false));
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

async fn publish_microphone(
    participant: LocalParticipant,
    processing: MicProcessing,
    encoding: VoiceEncoding,
) -> Result<(MicProcessing, LocalAudioTrack), livekit::RoomError> {
    let microphone = LocalAudioTrack::create_device_audio_track("microphone", processing.into());
    microphone.mute();
    participant
        .publish_track(
            LocalTrack::Audio(microphone.clone()),
            encoding.publish_options(),
        )
        .await?;
    Ok((processing, microphone))
}

enum RoomTarget {
    Channel(String),
    DirectCall(String),
}

async fn run_room(
    api: postline_core::Api,
    session: postline_core::Session,
    target: RoomTarget,
    audio_preferences: AudioPreferences,
    audio_session: Arc<Mutex<()>>,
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
        result = async {
            match target {
                RoomTarget::Channel(id) => api.join_voice(&session, &id).await,
                RoomTarget::DirectCall(id) => api.join_direct_call(&session, &id).await,
            }
        } => result,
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
    // PlatformAudio shares the process-wide audio device module. Let the
    // previous call release it before selecting devices for another room.
    let _audio_guard = tokio::select! {
        guard = audio_session.lock() => guard,
        _ = until_leave(&mut commands) => return,
    };
    let audio = match PlatformAudio::new() {
        Ok(audio) => audio,
        Err(error) => {
            let _ = events.send(Event::Failed(crate::locale::tf!("voice.audio_device_error", error = error)));
            return;
        }
    };
    // Apply device routing before the room can subscribe to audio or publish a mic.
    let (mut routes, warnings) = audio_preferences.apply(&audio);
    let address = ws_address(&join.url);
    let connect = tokio::select! {
        result = Room::connect(&address, &join.token, RoomOptions::default()) => result,
        _ = until_leave(&mut commands) => return,
    };
    let (room, mut room_events) = match connect {
        Ok(connection) => connection,
        Err(error) => { let _ = events.send(Event::Failed(error.to_string())); return; }
    };
    // Keep encoding stable throughout this connection, including processing-track replacements.
    let encoding = audio_preferences.encoding;
    let initial_microphone = tokio::select! {
        biased;
        _ = until_leave(&mut commands) => None,
        result = publish_microphone(room.local_participant(), audio_preferences.processing, encoding) => Some(result),
    };
    let mut microphone = match initial_microphone {
        Some(Ok((_, microphone))) => microphone,
        result => {
            if let Some(Err(error)) = result {
                let _ = events.send(Event::Failed(crate::locale::tf!("voice.microphone_error", error = error)));
            }
            let _ = room.close().await;
            return;
        }
    };
    if !audio_preferences.microphone_muted {
        microphone.unmute();
    }

    let _ = events.send(Event::Connected {
        people: list_people(&room),
        devices: AudioDevices::list(&audio),
        routes: routes.clone(),
        warnings,
        encoding,
    });
    let mut deafened = false;
    let mut muted_participants = BTreeSet::new();
    let mut volumes = audio_preferences.participant_volumes.get(&session.user.id).cloned().unwrap_or_default();
    let mut screen_volumes = audio_preferences.screen_volumes.get(&session.user.id).cloned().unwrap_or_default();
    let mut output_volume = audio_preferences.output_volume.min(100);
    apply_room_volume(&room, &volumes, &screen_volumes, output_volume, deafened, &muted_participants);
    let mut activity = activity::Activity::with_threshold(audio_preferences.speech_threshold_db);
    let mut local_speaking = false;
    let mut reconnecting = false;
    let mut meter = tokio::time::interval(activity::SAMPLE_INTERVAL);
    meter.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut replacement = None;
    let mut video_tracks = BTreeMap::<video::Kind, video::Publishing>::new();
    let mut last_network_update = Instant::now();
    let mut last_meter_update = Instant::now();
    // Use existing WebRTC stats polling; do not capture or record a second stream.
    const METER_UI_INTERVAL: Duration = Duration::from_millis(200);
    loop {
        tokio::select! {
            biased;
            command = commands.recv() => match command {
                Some(Command::Leave) | None => break,
                Some(Command::StartVideo(kind, target, gate)) => {
                    if !video_tracks.get(&kind).is_some_and(|track| !track.finished()) {
                        video_tracks.insert(kind, video::publish(kind, target, gate, room.local_participant(), events.clone()));
                    }
                }
                Some(Command::StopVideo(kind)) => {
                    if let Some(active) = video_tracks.get(&kind).filter(|track| !track.finished()) {
                        active.stop();
                    } else {
                        let _ = events.send(Event::VideoStatus(kind, false, None));
                    }
                }
                Some(Command::Microphone(muted)) => {
                    if muted {
                        microphone.mute();
                        clear_local_activity(&mut activity, &mut local_speaking, &events);
                    } else {
                        microphone.unmute();
                    }
                }
                Some(Command::Deafened(value)) => {
                    deafened = value;
                    set_remote_subscriptions(&room, deafened, &muted_participants);
                    apply_room_volume(&room, &volumes, &screen_volumes, output_volume, deafened, &muted_participants);
                    let _ = events.send(Event::Deafened(deafened));
                }
                Some(Command::MuteParticipant { id, muted }) => {
                    if muted {
                        muted_participants.insert(id);
                    } else {
                        muted_participants.remove(&id);
                    }
                    set_remote_subscriptions(&room, deafened, &muted_participants);
                    apply_room_volume(&room, &volumes, &screen_volumes, output_volume, deafened, &muted_participants);
                }
                Some(Command::ParticipantVolume { id, kind, percent }) => {
                    let selected_volumes = match kind {
                        VolumeKind::Microphone => &mut volumes,
                        VolumeKind::Screen => &mut screen_volumes,
                    };
                    selected_volumes.insert(id.clone(), percent.min(100));
                    let mic = volumes.get(&id).copied().unwrap_or(100);
                    let screen = screen_volumes.get(&id).copied().unwrap_or(100);
                    let output = if deafened || muted_participants.contains(&id) { 0 } else { output_volume };
                    if let Some(participant) = room.remote_participants().get(&ParticipantIdentity(id)) {
                        apply_participant_volume(participant, mic, screen, output);
                    }
                }
                Some(Command::OutputVolume(percent)) => {
                    output_volume = percent.min(100);
                    apply_room_volume(&room, &volumes, &screen_volumes, output_volume, deafened, &muted_participants);
                }
                Some(Command::SpeechThreshold(db)) => {
                    activity.set_threshold(db);
                }
                Some(Command::RefreshDevices) => {
                    let _ = events.send(Event::Devices(AudioDevices::list(&audio)));
                }
                Some(Command::ChangeDevice(change)) => {
                    let result = change.apply(&audio, &mut routes);
                    let _ = events.send(Event::DeviceChanged(change, result));
                }
                Some(Command::ChangeProcessing(processing)) => {
                    replacement = Some(Box::pin(publish_microphone(room.local_participant(), processing, encoding)));
                }
            },
            result = async { replacement.as_mut().expect("replacement pending").await }, if replacement.is_some() => {
                replacement = None;
                let result = match result {
                    Ok((processing, next)) => {
                        let muted = microphone.is_muted();
                        microphone.mute();
                        if let Err(error) = room.local_participant().unpublish_track(&microphone.sid()).await {
                            eprintln!("Postline voice: failed to remove the previous muted microphone: {error}");
                        }
                        if !muted {
                            next.unmute();
                        }
                        microphone = next;
                        clear_local_activity(&mut activity, &mut local_speaking, &events);
                        Ok(processing)
                    }
                    Err(error) => Err(crate::locale::tf!("voice.audio_processing_failed", error = error)),
                };
                let _ = events.send(Event::ProcessingChanged(result));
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
                Some(RoomEvent::TrackSubscribed { track: RemoteTrack::Audio(track), publication, participant })
                    if matches!(publication.source(), TrackSource::Microphone | TrackSource::ScreenshareAudio) => {
                    if deafened || muted_participants.contains(participant.identity().as_str()) {
                        track.rtc_track().set_volume(0.0);
                        publication.set_subscribed(false);
                    } else {
                        let identity = participant.identity();
                        let id = identity.as_str();
                        if let Some(gain) = remote_audio_gain(publication.source(),
                            volumes.get(id).copied().unwrap_or(100),
                            screen_volumes.get(id).copied().unwrap_or(100), output_volume) {
                            track.rtc_track().set_volume(gain);
                        }
                    }
                }
                Some(RoomEvent::TrackSubscribed { track: RemoteTrack::Video(track), publication, participant }) => {
                    let info = video::FeedInfo {
                        owner_id: participant.identity().to_string(),
                        name: participant.name(),
                        kind: if publication.source() == TrackSource::Screenshare { video::Kind::Screen } else { video::Kind::Camera },
                    };
                    let frames = video::receive(track, info.kind);
                    let _ = events.send(Event::VideoSubscribed(publication.sid().to_string(), info, frames));
                    if publication.source() == TrackSource::Screenshare {
                        let _ = events.send(Event::People(list_people(&room)));
                    }
                }
                Some(RoomEvent::TrackUnsubscribed { track: RemoteTrack::Video(_), publication, .. }) => {
                    let _ = events.send(Event::VideoUnsubscribed(publication.sid().to_string()));
                }
                Some(RoomEvent::TrackPublished { publication, participant }) => {
                    let locally_muted = muted_participants.contains(participant.identity().as_str());
                    if publication.kind() == TrackKind::Audio && (deafened || locally_muted) {
                        publication.set_subscribed(false);
                    }
                    if matches!(publication.source(), TrackSource::Microphone | TrackSource::Screenshare) {
                        let _ = events.send(Event::People(list_people(&room)));
                    }
                }
                Some(RoomEvent::TrackMuted { publication, .. } | RoomEvent::TrackUnmuted { publication, .. })
                    if matches!(publication.source(), TrackSource::Microphone | TrackSource::Screenshare) => {
                    let _ = events.send(Event::People(list_people(&room)));
                }
                Some(RoomEvent::TrackUnpublished { publication, .. }) => {
                    if publication.kind() == TrackKind::Video {
                        let _ = events.send(Event::VideoUnsubscribed(publication.sid().to_string()));
                    }
                    if matches!(publication.source(), TrackSource::Microphone | TrackSource::Screenshare) {
                        let _ = events.send(Event::People(list_people(&room)));
                    }
                }
                Some(RoomEvent::ConnectionQualityChanged { participant, quality })
                    if participant.identity() == room.local_participant().identity() => {
                    let _ = events.send(Event::ConnectionQuality(quality));
                }
                Some(RoomEvent::Reconnecting) => {
                    reconnecting = true;
                    let _ = events.send(Event::Reconnecting(true));
                    clear_local_activity(&mut activity, &mut local_speaking, &events);
                    let _ = events.send(Event::Speakers(Vec::new()));
                }
                Some(RoomEvent::Reconnected) => {
                    reconnecting = false;
                    let _ = events.send(Event::Reconnecting(false));
                    set_remote_subscriptions(&room, deafened, &muted_participants);
                    apply_room_volume(&room, &volumes, &screen_volumes, output_volume, deafened, &muted_participants);
                    let _ = events.send(Event::People(list_people(&room)));
                }
                Some(RoomEvent::Disconnected { .. }) | None => break,
                _ => {},
            },
            (level, sample) = async {
                meter.tick().await;
                microphone_stats(&microphone).await
            }, if !reconnecting && !microphone.is_muted() => {
                let now = Instant::now();
                if now.duration_since(last_network_update) >= Duration::from_secs(2) {
                    last_network_update = now;
                    let _ = events.send(Event::Network(sample));
                }
                if now.duration_since(last_meter_update) >= METER_UI_INTERVAL {
                    last_meter_update = now;
                    let _ = events.send(Event::InputLevel(input_level_percent(level)));
                }
                let speaking = activity.sample(level, now);
                if speaking != local_speaking {
                    local_speaking = speaking;
                    let _ = events.send(Event::LocalSpeaking(speaking));
                }
            },
        }
    }
    drop(replacement);
    drop(video_tracks);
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
                                microphone_muted: false,
                                screen_sharing: false,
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

    pub(super) fn join_voice_channel(&mut self, mut channel: Channel, window: &mut Window, cx: &mut Context<Self>) {
        if !channel.is_voice() || self.session.is_none() || self.server.is_none() {
            return;
        }
        if self.voice.channel_id.as_deref() == Some(channel.id.as_str()) {
            return;
        }
        if channel.server_id.is_none() {
            channel.server_id = self.server.as_ref().map(|server| server.id.clone());
        }
        self.end_current_direct_call(cx);
        let target = RoomTarget::Channel(channel.id.clone());
        self.connect_voice(target, channel.name.clone(), Some(channel), window, cx);
    }

    pub(super) fn connect_direct_voice(
        &mut self, call_id: String, peer_name: String, window: &mut Window, cx: &mut Context<Self>,
    ) {
        self.connect_voice(RoomTarget::DirectCall(call_id), peer_name, None, window, cx);
    }

    fn connect_voice(
        &mut self, target: RoomTarget, name: String, channel: Option<Channel>,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone() else { return };
        self.voice.leave(Some(&session.user.id));
        self.voice.phase = Phase::Connecting;
        self.sync_obs_voice();
        self.voice.channel_name = Some(name);
        self.voice.channel_id = channel.as_ref().map(|channel| channel.id.clone());
        self.voice.channel = channel;
        let generation = self.voice.generation;
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        self.voice.commands = Some(command_tx);
        self.runtime.spawn(run_room(
            self.api.clone(),
            session,
            target,
            self.voice.settings.preferences.clone(),
            self.voice.audio_session.clone(),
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
                        Event::Connected { people, devices, routes, warnings, encoding } => {
                            view.voice.phase = Phase::Connected;
                            view.voice.people = people;
                            view.voice.microphone_muted = view.voice.settings.preferences.microphone_muted;
                            view.voice.connected_at = Some(Instant::now());
                            view.voice.settings.devices = devices;
                            view.voice.settings.devices_scanned = true;
                            view.voice.settings.routes = routes;
                            view.voice.settings.warnings = warnings;
                            view.voice.settings.active_encoding = Some(encoding);
                            view.voice.settings.input_level = None;
                            view.voice.settings.connection_quality = None;
                            view.voice.settings.reconnecting = false;
                            view.prefetch_voice_banners(cx);
                            view.play_voice_cue(Cue::Join);
                        }
                        Event::VideoStatus(kind, active, error) => {
                            view.voice.video_pending.remove(&kind);
                            if active { view.voice.video_active.insert(kind); } else { view.voice.video_active.remove(&kind); }
                            if !active {
                                view.voice.video_readers.remove(kind.local_feed_id());
                                view.remove_voice_feed(kind.local_feed_id(), cx);
                            }
                            if kind == video::Kind::Screen {
                                view.update_system_screen_picker_error(error.clone());
                            }
                            view.voice.video_error = error;
                        }
                        Event::VideoSubscribed(id, info, frames) => view.attach_voice_feed(id, info, frames, cx),
                        Event::VideoUnsubscribed(id) => {
                            view.voice.video_readers.remove(&id);
                            view.remove_voice_feed(&id, cx);
                        }
                        Event::InputLevel(level) => {
                            let level = if view.voice.microphone_muted || view.voice.settings.reconnecting { None } else { level };
                            if view.voice.settings.input_level == level { return; }
                            view.voice.settings.input_level = level;
                            // Diagnostics do not trigger Workspace renders outside Voice & Video.
                            if !matches!(view.modal.as_ref().map(|modal| &modal.content),
                                Some(super::modals::ModalContent::Settings(super::modals::SettingsTab::VoiceVideo))) {
                                return;
                            }
                        }
                        Event::Network(sample) => {
                            if view.voice.network == sample { return; }
                            view.voice.network = sample;
                        }
                        Event::ConnectionQuality(quality) => {
                            if view.voice.settings.connection_quality == Some(quality) { return; }
                            view.voice.settings.connection_quality = Some(quality);
                        }
                        Event::Reconnecting(reconnecting) => {
                            view.voice.network = None;
                            view.voice.settings.reconnecting = reconnecting;
                            view.voice.settings.input_level = None;
                            view.voice.settings.connection_quality = None;
                        }
                        Event::Devices(devices) => {
                            view.voice.settings.devices = devices;
                            view.voice.settings.devices_scanned = true;
                            view.voice.settings.refreshing = false;
                        }
                        Event::DeviceChanged(change, result) => {
                            view.finish_device_switch(change, result, cx);
                        }
                        Event::ProcessingChanged(result) => {
                            view.finish_processing_change(result, cx);
                        }
                        Event::People(people) => {
                            let joined = people.iter().any(|person| {
                                Some(person.id.as_str()) != own_id
                                    && !view.voice.people.iter().any(|previous| previous.id == person.id)
                            });
                            let left = view.voice.people.iter().any(|person| {
                                Some(person.id.as_str()) != own_id
                                    && !people.iter().any(|next| next.id == person.id)
                            });
                            if left {
                                // Do not retain video or its textures if a participant leaves
                                // without an explicit TrackUnsubscribed event.
                                let departed_feeds: Vec<_> = view.voice.video_feeds.iter()
                                    .filter(|(_, feed)| {
                                        let owner = &feed.read(cx).info.owner_id;
                                        view.voice.people.iter().any(|person| &person.id == owner)
                                            && !people.iter().any(|person| &person.id == owner)
                                    })
                                    .map(|(id, _)| id.clone()).collect();
                                for id in departed_feeds {
                                    view.voice.video_readers.remove(&id);
                                    view.remove_voice_feed(&id, cx);
                                }
                            }
                            view.voice.update_people(people);
                            view.prefetch_voice_banners(cx);
                            if view.voice.phase == Phase::Connected {
                                if joined {
                                    view.play_voice_cue(Cue::Join);
                                } else if left {
                                    if view.end_current_direct_call(cx) {
                                        return;
                                    }
                                    view.play_voice_cue(Cue::Leave);
                                }
                            }
                        }
                        Event::Speakers(speakers) => {
                            if !view.voice.update_speakers(&speakers, own_id) {
                                return;
                            }
                        }
                        Event::LocalSpeaking(speaking) => {
                            if !view.voice.update_local_speaking(own_id, speaking) {
                                return;
                            }
                        }
                        Event::Deafened(value) => {
                            if view.voice.deafened != value {
                                view.voice.deafened = value;
                                view.play_voice_cue(if value { Cue::Deafen } else { Cue::Undeafen });
                            }
                        }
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
                            let was_connected = view.voice.phase == Phase::Connected;
                            view.voice.leave(own_id);
                            if was_connected {
                                view.play_voice_cue(Cue::Leave);
                            }
                            view.voice.departures.remove(&generation);
                            view.invalidate_voice_roster(cx);
                        }
                    }
                    if done {
                        view.end_current_direct_call(cx);
                    }
                    view.sync_obs_voice();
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
        self.end_current_direct_call(cx);
        self.leave_voice_transport(cx);
    }

    pub(super) fn leave_voice_transport(&mut self, cx: &mut Context<Self>) {
        if self.voice.phase == Phase::Connected {
            self.play_voice_cue(Cue::Leave);
        }
        self.voice.leave(self.session.as_ref().map(|session| session.user.id.as_str()));
        self.sync_obs_voice();
        cx.notify();
    }

    pub(super) fn toggle_voice_microphone(&mut self, cx: &mut Context<Self>) {
        if self.voice.phase != Phase::Connected { return; }
        self.set_voice_microphone_muted(!self.voice.microphone_muted, cx);
    }

    fn set_voice_microphone_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        if self.voice.phase == Phase::Connecting {
            return;
        }
        if self.voice.phase == Phase::Disconnected {
            self.remember_voice_microphone(muted, cx);
            return;
        }
        if !self.voice.commands.as_ref().is_some_and(|commands| {
            commands.send(Command::Microphone(muted)).is_ok()
        }) {
            return;
        }
        if self.voice.microphone_muted != muted {
            self.voice.microphone_muted = muted;
            self.voice.network = None;
            self.play_voice_cue(if muted { Cue::Mute } else { Cue::Unmute });
        }
        if muted {
            self.voice.settings.input_level = None;
            let own_id = self.session.as_ref().map(|session| session.user.id.as_str());
            self.voice.update_local_speaking(own_id, false);
        }
        self.remember_voice_microphone(muted, cx);
        self.sync_obs_voice();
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
        let quality = crate::locale::tf!("voice.connection_quality", quality = self.voice.settings.quality_label());
        let mut settings_hint = format!("{} · {}", tr("voice.settings_title"), quality);
        if let Some(sample) = self.voice.network {
            settings_hint.push_str(&format!(" · {}", sample.label()));
        }
        let chat = self.voice.channel.as_ref().filter(|room| {
            room.linked_text_channel_id.as_ref().is_some_and(|id| !id.is_empty())
        });
        let channel_name = self.voice.channel_name.clone().unwrap_or_default();
        let name_hint = channel_name.clone();
        let destination = chat.and_then(|room| {
            Some(super::title_navigation::Destination::Server {
                id: room.server_id.clone()?,
                channel: room.linked_text_channel_id.clone(),
            })
        }).filter(|target| *target != self.title_destination());
        let status = match self.voice.phase {
            Phase::Connected if self.voice.settings.reconnecting => tr("voice.connection_reconnecting"),
            Phase::Connected => tr("voice.connected"),
            Phase::Connecting => tr("app.connecting"),
            Phase::Disconnected => tr("voice.disconnected"),
        };
        div()
            .id("voice-dock-section")
            .w_full()
            .h(px(VOICE_DOCK_SECTION_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .p(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        super::controls::icon_action("voice-device-settings", settings_hint, VOICE)
                            .size(px(28.)).flex_shrink_0().p_0()
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_modal(super::modals::ModalContent::Settings(
                                    super::modals::SettingsTab::VoiceVideo,
                                ), window, cx);
                            })),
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
                                            .when(self.voice.settings.reconnecting, |label| label.text_color(colors.danger))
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
                                    .id("voice-dock-channel")
                                    .text_sm()
                                    .truncate()
                                    .tooltip(move |window, cx| crate::ui::popup::tooltip(name_hint.clone(), window, cx))
                                    .when_some(destination, |name, target| {
                                        name.cursor_pointer().hover(|name| name.underline())
                                            .on_click(cx.listener(move |view, _, window, cx| {
                                                view.record_title_navigation(target.clone());
                                                if !view.open_title_destination(target.clone(), window, cx) {
                                                    view.notice = Some(tr("chat_tools.tab_unavailable").into());
                                                }
                                            }))
                                    })
                                    .child(channel_name),
                            ),
                    )
                    .child(self.video_button(video::Kind::Camera, cx))
                    .child(self.video_button(video::Kind::Screen, cx)),
            )
            .child(self.call_controls(false, cx))
    }

    fn call_controls(&self, stage: bool, cx: &mut Context<Self>) -> gpui::Div {
        let colors = Theme::global(cx).colors;
        let connected = self.voice.phase == Phase::Connected;
        let chat = self.voice.channel.as_ref().filter(|room| {
            room.linked_text_channel_id.as_ref().is_some_and(|id| !id.is_empty())
        });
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
            .flex()
            .items_center()
            .gap(px(2.))
            .child(
                button("voice-global-microphone")
                    .when(self.voice.microphone_muted, |button| button.text_color(colors.danger))
                    .disabled(!connected)
                    .tooltip(if self.voice.microphone_muted {
                        tr("voice.microphone_off")
                    } else {
                        tr("voice.microphone_on")
                    })
                    .child(super::controls::ActionGlyph(mic_icon))
                    .on_click(
                        cx.listener(|view, _, _, cx| view.toggle_voice_microphone(cx)),
                    ),
            )
            .child(self.device_arrow(true, cx))
            .child(
                button("voice-global-sound")
                    .when(self.voice.deafened, |button| button.text_color(colors.danger))
                    .disabled(!connected)
                    .tooltip(if self.voice.deafened {
                        tr("voice.sound_off")
                    } else {
                        tr("voice.sound_on")
                    })
                    .child(super::controls::ActionGlyph(audio_icon))
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_voice_deafen(cx))),
            )
            .child(self.device_arrow(false, cx))
            .when(stage, |row| row
                .child(self.video_button(video::Kind::Camera, cx))
                .child(self.video_button(video::Kind::Screen, cx)))
            .when_some(chat, |row, room| {
                let room = room.clone();
                row.child(button("voice-global-chat")
                    .selected(self.voice_chat_open_for(&room))
                    .tooltip(self.voice_chat_action(&room))
                    .child(super::controls::ActionGlyph(CHAT))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.toggle_floating_voice_chat(room.clone(), window, cx);
                    })))
            })
            .child(
                button("voice-global-disconnect")
                    .disabled(self.voice.phase == Phase::Disconnected)
                    .text_color(colors.danger)
                    .tooltip(if self.voice.phase == Phase::Connecting {
                        tr("common.cancel")
                    } else { tr("voice.disconnect") })
                    .child(super::controls::ActionGlyph(CALL_END))
                    .on_click(cx.listener(|view, _, _, cx| view.leave_voice(cx))),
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
        Some(
            div()
                .flex()
                .flex_col()
                .pl(px(32.))
                .pr_1()
                .pb_1()
                .children(people.iter().map(|person| {
                    let id = person.id.clone();
                    let target = super::profiles::ProfileTarget::new(
                        id.clone(),
                        self.server.as_ref().map(|server| server.id.as_str()),
                    );
                    let name = self.authors.get(&person.id).unwrap_or(&person.name);
                    let source = self.author_avatar_source(&person.id, None);
                    let menu_channel = channel_id.to_owned();
                    let row = Button::new(gpui::SharedString::from(format!(
                        "voice-person-{channel_id}-{id}"
                    )))
                    .ghost()
                    .row()
                    .w_full()
                    .h(px(30.))
                    .min_h(px(0.))
                    .px_1()
                    .py_0()
                    .justify_start()
                    .tooltip(name.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .min_w(px(0.))
                            .gap_2()
                            .child(speaking_avatar(
                                self.person_avatar(name, source, px(22.), cx.weak_entity()),
                                px(22.),
                                person.speaking,
                                cx,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .when(
                                person.microphone_muted
                                    || (self.voice.microphone_muted && self.is_own_voice_person(&id)),
                                |row| row.child(div().flex_shrink_0().child(action_icon(MIC_OFF).size(px(13.)))),
                            )
                            .when(
                                self.voice.sound_muted_for(&id, self.is_own_voice_person(&id)),
                                |row| row.child(div().flex_shrink_0().child(action_icon(HEADPHONES_OFF).size(px(13.)))),
                            )
                            .when(self.voice.person_is_live(channel_id, person, self.is_own_voice_person(&id)),
                                |row| row.child(video::live_badge(cx))),
                    )
                    .on_click(cx.listener(move |view, event, window, cx| {
                        view.show_voice_person_profile(
                            target.clone(),
                            super::controls::menu_position(event).y,
                            window,
                            cx,
                        );
                    }));
                    div()
                        .id(gpui::SharedString::from(format!("voice-person-row-{channel_id}-{id}")))
                        .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            view.show_voice_participant_menu(&menu_channel, &id, event.position, window, cx);
                        }))
                        .child(row)
                })),
        )
    }

    fn show_voice_person_profile(
        &mut self,
        target: super::profiles::ProfileTarget,
        y: gpui::Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use super::panels::RAIL_WIDTH;
        use crate::appearance::{
            themes::{Side, ThemeLibrary},
            Panel,
        };

        let width = f32::from(window.viewport_size().width);
        let layout = self.workspace_panel_layout(
            window, cx, Panel::Channels, self.members_visible(window, cx),
        );
        let edge = RAIL_WIDTH + layout.left + 8.;
        let (x, corner) = match ThemeLibrary::layout(cx).positions.navigation {
            Side::Left => (edge, gpui::Corner::TopLeft),
            Side::Right => (width - edge, gpui::Corner::TopRight),
        };
        let max_width = px((width - edge - 8.).max(0.));
        self.show_mini_profile_anchored(
            target,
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
    fn screen_and_microphone_gain_are_independent() {
        assert_eq!(remote_audio_gain(TrackSource::Microphone, 20, 80, 50), Some(0.1));
        assert_eq!(remote_audio_gain(TrackSource::ScreenshareAudio, 20, 80, 50), Some(0.4));
        assert_eq!(remote_audio_gain(TrackSource::Microphone, 100, 0, 100), Some(1.0));
        assert_eq!(remote_audio_gain(TrackSource::ScreenshareAudio, 100, 0, 100), Some(0.0));
        assert_eq!(remote_audio_gain(TrackSource::ScreenshareAudio, 100, 100, 0), Some(0.0));
        assert_eq!(remote_audio_gain(TrackSource::Camera, 100, 100, 100), None);
    }

    #[test]
    fn sound_indicator_matches_local_deafen_and_participant_mute() {
        let mut voice = Voice::default();
        assert!(!voice.sound_muted_for("own", true));
        voice.deafened = true;
        assert!(voice.sound_muted_for("own", true));
        assert!(!voice.sound_muted_for("remote", false));
        voice.muted_participants.insert("remote".into());
        assert!(voice.sound_muted_for("remote", false));
        voice.deafened = false;
        assert!(!voice.sound_muted_for("own", true));
        assert!(voice.sound_muted_for("remote", false));
    }

    #[test]
    fn platform_microphone_tracks_can_be_replaced_while_both_are_muted() {
        use livekit::rtc_engine::lk_runtime::LkRuntime;
        use livekit::webrtc::audio_source::AudioSourceOptions;

        for _ in 0..3 {
            let runtime = LkRuntime::instance();
            let current = LocalAudioTrack::create_device_audio_track(
                "microphone",
                MicProcessing::default().into(),
            );
            let next = LocalAudioTrack::create_device_audio_track(
                "microphone",
                AudioSourceOptions::default(),
            );

            current.mute();
            next.mute();
            assert!(!current.is_enabled());
            assert!(!next.is_enabled());
            assert_ne!(current.rtc_track().id(), next.rtc_track().id());
            drop(current);
            assert!(!next.is_enabled());
            next.unmute();
            assert!(next.is_enabled());

            let abandoned = LocalAudioTrack::create_device_audio_track(
                "microphone",
                MicProcessing::default().into(),
            );
            abandoned.mute();
            drop(abandoned);
            assert!(next.is_enabled());

            drop(next);
            drop(runtime);
        }
    }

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
    fn live_badge_requires_active_room_and_confirmed_screen_share() {
        let mut voice = Voice::default();
        let mut person = Person { id: "user".into(), name: "User".into(), speaking: false,
            microphone_muted: false, screen_sharing: true };
        assert!(!voice.person_is_live("room", &person, false));
        voice.phase = Phase::Connected;
        voice.channel_id = Some("room".into());
        assert!(voice.person_is_live("room", &person, false));
        assert!(!voice.person_is_live("other", &person, false));
        assert!(!voice.person_is_live("room", &person, true));
        voice.video_pending.insert(video::Kind::Screen);
        assert!(!voice.person_is_live("room", &person, true));
        voice.video_active.insert(video::Kind::Camera);
        assert!(!voice.person_is_live("room", &person, true));
        voice.video_active.insert(video::Kind::Screen);
        assert!(voice.person_is_live("room", &person, true));
        voice.video_active.remove(&video::Kind::Screen);
        assert!(!voice.person_is_live("room", &person, true));
        person.screen_sharing = false;
        assert!(!voice.person_is_live("room", &person, false));
    }

    #[test]
    fn live_people_override_the_preview_only_for_the_connected_room() {
        let mut voice = Voice::default();
        let person = Person {
            id: "remote".into(),
            name: "Remote".into(),
            speaking: false,
            microphone_muted: false,
            screen_sharing: false,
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
            microphone_muted: false,
            screen_sharing: false,
        };
        let remote = Person {
            id: "remote".into(),
            name: "Remote".into(),
            speaking: true,
            microphone_muted: false,
            screen_sharing: false,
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
    fn own_speaking_is_local_and_remote_speakers_follow_livekit() {
        let mut voice = Voice::default();
        voice.people = vec![
            Person { id: "own".into(), name: "Own".into(), speaking: false, microphone_muted: false, screen_sharing: false },
            Person { id: "remote".into(), name: "Remote".into(), speaking: false, microphone_muted: false, screen_sharing: false },
        ];
        assert!(!voice.update_local_speaking(Some("own"), true), "muted microphone");
        voice.microphone_muted = false;
        assert!(voice.update_speakers(&["own".into(), "remote".into()], Some("own")));
        assert!(!voice.people[0].speaking, "own LiveKit events are ignored");
        assert!(voice.people[1].speaking);
        assert!(voice.update_local_speaking(Some("own"), true));
        voice.update_people(vec![
            Person { id: "own".into(), name: "Renamed".into(), speaking: false, microphone_muted: false, screen_sharing: false },
            Person { id: "remote".into(), name: "Remote".into(), speaking: false, microphone_muted: false, screen_sharing: false },
        ]);
        assert!(voice.people.iter().all(|person| person.speaking), "roster refresh preserves active speech");
        let mut roster = voice.people.clone();
        roster[1].microphone_muted = true;
        voice.update_people(roster);
        voice.update_speakers(&["remote".into()], Some("own"));
        assert!(!voice.people[1].speaking, "a muted microphone ignores stale speaker events");
        assert!(!voice.update_speakers(&[], Some("own")));
        assert!(voice.people[0].speaking, "local speech survives an empty LiveKit speaker set");
        assert!(voice.update_local_speaking(Some("own"), false));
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
        voice.pins.insert(stage::Pin::Person("user".into()));
        voice.pins.insert(stage::Pin::Screen("screen".into()));
        voice.mini.stream = Some("screen".into());
        voice.network = NetworkSample::new(0.015, 0.01, 1);
        voice.leave(None);
        assert!(voice.pins.is_empty());
        assert!(voice.mini.stream.is_none());
        assert!(voice.network.is_none());
        assert_eq!(voice.phase, Phase::Disconnected);
        assert_eq!(voice.channel_id, None);
        assert!(voice.unavailable_channel_id.is_none());
        assert!(voice.microphone_muted);
        assert!(voice.connected_at.is_none());
    }
}
