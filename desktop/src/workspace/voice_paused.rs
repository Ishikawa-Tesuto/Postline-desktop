//! Text-only alpha: retain voice rooms and their linked text chat without
//! initializing LiveKit/WebRTC or recording/playing audio.
use gpui::{div, Context, IntoElement, Window};
use postline_core::Channel;
use super::Workspace;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase { Disconnected, Connecting, Connected }

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Person { pub id: String, pub name: String, pub speaking: bool }

pub(super) struct Voice {
    pub phase: Phase,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub people: Vec<Person>,
    pub microphone_muted: bool,
    pub deafened: bool,
    pub unavailable_channel_id: Option<String>,
}
impl Default for Voice {
    fn default() -> Self {
        Self {
            phase: Phase::Disconnected,
            channel_id: None,
            channel_name: None,
            people: Vec::new(),
            microphone_muted: true,
            deafened: false,
            unavailable_channel_id: None,
        }
    }
}
impl Voice {
    pub fn leave(&mut self) {
        self.phase = Phase::Disconnected;
        self.channel_id = None;
        self.channel_name = None;
        self.people.clear();
        self.microphone_muted = true;
        self.deafened = false;
        self.unavailable_channel_id = None;
    }
}
impl Workspace {
    pub(super) fn join_voice_channel(&mut self, room: Channel, _window: &mut Window, cx: &mut Context<Self>) {
        self.voice.leave();
        self.voice.channel_name = Some(room.name);
        self.voice.unavailable_channel_id = Some(room.id);
        cx.notify();
    }
    pub(super) fn leave_voice(&mut self, cx: &mut Context<Self>) {
        self.voice.leave();
        cx.notify();
    }
    pub(super) fn toggle_voice_microphone(&mut self, _cx: &mut Context<Self>) {}
    pub(super) fn toggle_voice_deafen(&mut self, _cx: &mut Context<Self>) {}
    pub(super) fn voice_people(&self, _channel_id: &str, _cx: &Context<Self>) -> impl IntoElement { div() }
    pub(super) fn voice_dock_section(&self, _cx: &mut Context<Self>) -> impl IntoElement { div() }
}
