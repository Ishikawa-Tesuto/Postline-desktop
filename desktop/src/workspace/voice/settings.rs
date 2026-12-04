use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use gpui::{div, prelude::*, px, Context, Pixels, Point, Window};
use gpui_component::{Disableable, Icon, IconName, Theme};
use livekit::webrtc::audio_source::AudioSourceOptions;
use livekit::{PlatformAudio, PlayoutDeviceId, RecordingDeviceId};
use serde::{Deserialize, Serialize};

use super::{Command, Phase};
use crate::locale::tr;
use crate::ui::menu::{Item, Menu};
use crate::workspace::{controls, menus::MenuKind, modals::{settings_card, ModalContent, SettingsTab}, Workspace};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
}

impl Device {
    fn stable_id(id: &str) -> bool {
        !id.is_empty() && !id.starts_with("index:")
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AudioPreferences {
    input: Option<Device>,
    output: Option<Device>,
    pub(super) microphone_muted: bool,
    pub(super) participant_volumes: std::collections::BTreeMap<String, std::collections::BTreeMap<String, u8>>,
    #[serde(flatten)]
    pub(super) processing: MicProcessing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct MicProcessing {
    echo_cancellation: bool,
    noise_suppression: bool,
    auto_gain: bool,
}

impl Default for MicProcessing {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            noise_suppression: true,
            auto_gain: true,
        }
    }
}

impl From<MicProcessing> for AudioSourceOptions {
    fn from(settings: MicProcessing) -> Self {
        Self {
            echo_cancellation: settings.echo_cancellation,
            noise_suppression: settings.noise_suppression,
            auto_gain_control: settings.auto_gain,
        }
    }
}

fn settings_path() -> io::Result<PathBuf> {
    dirs::config_dir()
        .map(|dir| dir.join("Postline").join("voice-audio.json"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr("themes.configuration_directory_unavailable")))
}

impl AudioPreferences {
    fn write(&self, path: &Path, revision: u64, latest_write: &Mutex<u64>) -> io::Result<()> {
        // Blocking tasks may start out of order. An older snapshot must
        // never replace a newer microphone, device or processing choice.
        let mut latest = latest_write.lock()
            .map_err(|_| io::Error::other("voice settings writer failed"))?;
        if revision <= *latest {
            return Ok(());
        }
        *latest = revision;
        let folder = path.parent().expect("voice settings have a parent");
        std::fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(file.as_file_mut(), self)?;
        file.as_file().sync_all()?;
        file.persist(path).map(|_| ()).map_err(|error| error.error)
    }

    pub(super) fn apply(&self, audio: &PlatformAudio) -> (AudioRoutes, [Option<String>; 2]) {
        let mut routes = AudioRoutes::default();
        let mut warnings = [None, None];
        if let Some(device) = self.input.as_ref().filter(|device| Device::stable_id(&device.id)) {
            match audio.set_recording_device(&RecordingDeviceId::from_unchecked_guid(&device.id)) {
                Ok(()) => routes.input = Some(device.clone()),
                Err(error) => warnings[0] = Some(crate::locale::tf!("voice.device_selection_failed", name = device.name.as_str(), error = error)),
            }
        }
        if let Some(device) = self.output.as_ref().filter(|device| Device::stable_id(&device.id)) {
            match audio.set_playout_device(&PlayoutDeviceId::from_unchecked_guid(&device.id)) {
                Ok(()) => routes.output = Some(device.clone()),
                Err(error) => warnings[1] = Some(crate::locale::tf!("voice.device_selection_failed", name = device.name.as_str(), error = error)),
            }
        }
        (routes, warnings)
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct AudioRoutes {
    input: Option<Device>,
    output: Option<Device>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}

#[derive(Debug, Clone)]
pub(super) struct DeviceChange {
    direction: Direction,
    device: Option<Device>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RouteUpdate {
    Applied,
    NextConnection,
}

impl DeviceChange {
    pub(super) fn apply(&self, audio: &PlatformAudio, routes: &mut AudioRoutes) -> Result<RouteUpdate, String> {
        let available = AudioDevices::list(audio);
        let devices = match self.direction {
            Direction::Input => &available.input,
            Direction::Output => &available.output,
        };
        let current = match self.direction {
            Direction::Input => &mut routes.input,
            Direction::Output => &mut routes.output,
        };
        self.switch_route(devices, current, |id| match self.direction {
            Direction::Input => audio.switch_recording_device(&RecordingDeviceId::from_unchecked_guid(id)),
            Direction::Output => audio.switch_playout_device(&PlayoutDeviceId::from_unchecked_guid(id)),
        })
    }

    fn switch_route<E: std::fmt::Display>(
        &self,
        devices: &[Device],
        current: &mut Option<Device>,
        mut switch: impl FnMut(&str) -> Result<(), E>,
    ) -> Result<RouteUpdate, String> {
        if *current == self.device && self.device.as_ref().is_none_or(|device| {
            devices.iter().any(|available| available.id == device.id)
        }) {
            return Ok(RouteUpdate::Applied);
        }
        let default = devices.iter().find(|device| device.id == "default");
        let Some(choice) = self.device.as_ref().or(default) else {
            return Ok(RouteUpdate::NextConnection);
        };
        if !devices.iter().any(|device| device.id == choice.id) {
            return Err(tr("voice.device_disconnected").into());
        }
        if let Err(error) = switch(&choice.id) {
            let previous = current.as_ref().or(default);
            let recovered = previous
                .filter(|device| devices.iter().any(|item| item.id == device.id))
                .is_some_and(|device| switch(&device.id).is_ok());
            let mut message = crate::locale::tf!("voice.device_selection_failed", name = choice.name.as_str(), error = error);
            if !recovered {
                message.push(' ');
                message.push_str(tr("voice.device_recovery_failed"));
            }
            return Err(message);
        }
        *current = self.device.clone();
        Ok(RouteUpdate::Applied)
    }
}

#[derive(Debug, Default)]
pub(super) struct AudioDevices {
    input: Vec<Device>,
    output: Vec<Device>,
}

impl AudioDevices {
    pub(super) fn list(audio: &PlatformAudio) -> Self {
        let choice = |id: &str, name: String| {
            // An index can point to a different device after a restart or unplug.
            (Device::stable_id(id) && !name.is_empty()).then(|| Device {
                id: id.to_owned(),
                name,
            })
        };
        Self {
            input: audio.recording_devices().filter_map(|device| choice(device.id.as_str(), device.name)).collect(),
            output: audio.playout_devices().filter_map(|device| choice(device.id.as_str(), device.name)).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_voice_settings_keep_system_devices_and_existing_processing_defaults() {
        let preferences: AudioPreferences = serde_json::from_str("{}").unwrap();
        assert!(preferences.input.is_none() && preferences.output.is_none());
        assert!(!preferences.microphone_muted);
        assert_eq!(preferences.processing, MicProcessing::default());
    }

    #[test]
    fn saved_device_identity_and_processing_choices_survive_a_round_trip() {
        let input = Device { id: "input-guid".into(), name: "USB microphone".into() };
        let mut preferences: AudioPreferences =
            serde_json::from_str(r#"{"noise_suppression":false,"auto_gain":false}"#).unwrap();
        preferences.input = Some(input.clone());
        preferences.participant_volumes.entry("account-one".into()).or_default().insert("listener".into(), 25);
        preferences.participant_volumes.entry("account-two".into()).or_default().insert("listener".into(), 75);
        let restored: AudioPreferences = serde_json::from_slice(&serde_json::to_vec(&preferences).unwrap()).unwrap();
        assert_eq!(restored.input, Some(input));
        assert_eq!(restored.participant_volumes["account-one"]["listener"], 25);
        assert_eq!(restored.participant_volumes["account-two"]["listener"], 75);
        assert_eq!(restored.processing, preferences.processing);
        let options = AudioSourceOptions::from(restored.processing);
        assert!(options.echo_cancellation);
        assert!(!options.noise_suppression);
        assert!(!options.auto_gain_control);
        assert!(!Device::stable_id("index:1"));
    }

    #[test]
    fn the_latest_microphone_choice_is_saved_even_when_writes_start_out_of_order() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("voice-audio.json");
        let latest_write = Mutex::default();
        let unmuted = AudioPreferences::default();
        let muted = AudioPreferences {
            microphone_muted: true,
            ..unmuted.clone()
        };

        muted.write(&path, 2, &latest_write).unwrap();
        unmuted.write(&path, 1, &latest_write).unwrap();
        let loaded: AudioPreferences = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(loaded.microphone_muted);

        unmuted.write(&path, 3, &latest_write).unwrap();
        let loaded: AudioPreferences = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(!loaded.microphone_muted);
    }

    #[test]
    fn hot_switch_commits_only_an_available_device_that_the_driver_accepts() {
        let old = Device { id: "old".into(), name: "Old".into() };
        let new = Device { id: "new".into(), name: "New".into() };
        let change = DeviceChange { direction: Direction::Output, device: Some(new.clone()) };
        let mut active = Some(old.clone());
        assert!(change.switch_route(&[old.clone()], &mut active, |_| -> Result<(), &str> {
            panic!("a disconnected device must not reach the driver")
        }).is_err());

        let mut attempted = Vec::new();
        let result = change.switch_route(&[old.clone(), new.clone()], &mut active, |id| {
            attempted.push(id.to_owned());
            if id == "new" { Err("device error") } else { Ok(()) }
        });
        assert!(result.is_err());
        assert_eq!(attempted, ["new", "old"]);
        assert_eq!(active, Some(old.clone()));

        assert_eq!(change.switch_route(&[old, new.clone()], &mut active, |_| Ok::<_, &str>(())), Ok(RouteUpdate::Applied));
        assert_eq!(active, Some(new));
    }

    #[test]
    fn system_default_defers_only_when_there_is_no_default_route_in_the_driver_list() {
        let explicit = Device { id: "usb".into(), name: "USB".into() };
        let change = DeviceChange { direction: Direction::Input, device: None };
        let mut active = Some(explicit.clone());
        assert_eq!(change.switch_route(&[explicit.clone()], &mut active, |_| -> Result<(), &str> {
            panic!("index zero must not be treated as system default")
        }), Ok(RouteUpdate::NextConnection));
        assert_eq!(active, Some(explicit.clone()));
        let default = Device { id: "default".into(), name: "System".into() };
        assert_eq!(change.switch_route(&[explicit, default], &mut active, |id| {
            assert_eq!(id, "default");
            Ok::<_, &str>(())
        }), Ok(RouteUpdate::Applied));
        assert!(active.is_none());
    }
}

#[derive(Default)]
pub(super) struct VoiceSettings {
    pub(super) preferences: AudioPreferences,
    pub(super) devices: AudioDevices,
    pub(super) warnings: [Option<String>; 2],
    pub(super) refreshing: bool,
    pub(super) switching: bool,
    pub(super) applying_processing: bool,
    pub(super) routes: AudioRoutes,
    pub(super) deferred_default: [bool; 2],
    save_revision: u64,
    latest_write: Arc<Mutex<u64>>,
    error: Option<String>,
}

impl VoiceSettings {
    fn busy(&self, phase: Phase) -> bool {
        self.switching || self.applying_processing || phase == Phase::Connecting
    }

    pub(super) fn load() -> Self {
        let result = settings_path()
            .and_then(std::fs::read)
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other));
        match result {
            Ok(preferences) => Self { preferences, ..Self::default() },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => Self {
                error: Some(crate::locale::tf!("voice.settings_read_error", error = error)),
                ..Self::default()
            },
        }
    }
}

impl Workspace {
    fn refresh_voice_devices(&mut self, cx: &mut Context<Self>) {
        if self.voice.settings.refreshing || self.voice.settings.busy(self.voice.phase) {
            return;
        }
        if self.voice.phase == Phase::Connected {
            self.voice.settings.refreshing = self.voice.commands.as_ref()
                .is_some_and(|commands| commands.send(Command::RefreshDevices).is_ok());
            cx.notify();
            return;
        }
        self.voice.settings.refreshing = true;
        self.voice.settings.error = None;
        let generation = self.voice.generation;
        let audio_session = self.voice.audio_session.clone();
        let request = self.runtime.spawn_blocking(move || {
            let _guard = audio_session.try_lock()
                .map_err(|_| tr("voice.device_change_unavailable").to_owned())?;
            let audio = PlatformAudio::new()
                .map_err(|error| crate::locale::tf!("voice.audio_device_error", error = error))?;
            Ok(AudioDevices::list(&audio))
        });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                if view.voice.generation != generation {
                    return;
                }
                let settings = &mut view.voice.settings;
                settings.refreshing = false;
                match result {
                    Ok(Ok(devices)) => settings.devices = devices,
                    Ok(Err(error)) => settings.error = Some(error),
                    Err(error) => settings.error = Some(crate::locale::tf!("voice.audio_device_error", error = error)),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn remember_voice_microphone(&mut self, muted: bool, cx: &mut Context<Self>) {
        let mut preferences = self.voice.settings.preferences.clone();
        preferences.microphone_muted = muted;
        self.save_voice_preferences(preferences, cx);
    }

    pub(super) fn save_voice_preferences(&mut self, preferences: AudioPreferences, cx: &mut Context<Self>) {
        let settings = &mut self.voice.settings;
        settings.error = None;
        settings.preferences = preferences.clone();
        settings.save_revision += 1;
        let revision = settings.save_revision;
        let latest_write = settings.latest_write.clone();
        let request = self.runtime.spawn_blocking(move || {
            preferences.write(&settings_path()?, revision, &latest_write)
        });
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = view.update(cx, |view, cx| {
                let settings = &mut view.voice.settings;
                if settings.save_revision != revision {
                    return;
                }
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => settings.error = Some(crate::locale::tf!("voice.settings_write_error", error = error)),
                    Err(error) => settings.error = Some(crate::locale::tf!("voice.settings_write_error", error = error)),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn set_voice_device(&mut self, change: DeviceChange, cx: &mut Context<Self>) {
        let settings = &self.voice.settings;
        if settings.busy(self.voice.phase) {
            return;
        }
        if self.voice.phase == Phase::Connected {
            if self.voice.commands.as_ref().is_some_and(|commands| {
                commands.send(Command::ChangeDevice(change)).is_ok()
            }) {
                self.voice.settings.switching = true;
                self.voice.settings.error = None;
            } else {
                self.voice.settings.error = Some(tr("voice.device_change_unavailable").into());
            }
            cx.notify();
        } else {
            self.finish_device_switch(change, Ok(RouteUpdate::NextConnection), cx);
        }
    }

    fn set_mic_processing(&mut self, processing: MicProcessing, cx: &mut Context<Self>) {
        let settings = &mut self.voice.settings;
        if settings.busy(self.voice.phase) || settings.preferences.processing == processing {
            return;
        }
        if self.voice.phase == Phase::Connected {
            if self.voice.commands.as_ref().is_some_and(|commands| {
                commands.send(Command::ChangeProcessing(processing)).is_ok()
            }) {
                settings.applying_processing = true;
                settings.error = None;
            } else {
                settings.error = Some(tr("voice.processing_change_unavailable").into());
            }
            cx.notify();
        } else {
            self.finish_processing_change(Ok(processing), cx);
        }
    }

    pub(super) fn finish_processing_change(
        &mut self,
        result: Result<MicProcessing, String>,
        cx: &mut Context<Self>,
    ) {
        let settings = &mut self.voice.settings;
        settings.applying_processing = false;
        match result {
            Ok(processing) => {
                let mut preferences = settings.preferences.clone();
                preferences.processing = processing;
                self.save_voice_preferences(preferences, cx);
            }
            Err(error) => {
                settings.error = Some(error);
                cx.notify();
            }
        }
    }

    pub(super) fn finish_device_switch(
        &mut self,
        change: DeviceChange,
        result: Result<RouteUpdate, String>,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.voice.settings;
        state.switching = false;
        match result {
            Ok(update) => {
                let mut preferences = state.preferences.clone();
                let (index, route, preferred) = match change.direction {
                    Direction::Input => (0, &mut state.routes.input, &mut preferences.input),
                    Direction::Output => (1, &mut state.routes.output, &mut preferences.output),
                };
                if update == RouteUpdate::Applied {
                    *route = change.device.clone();
                    state.warnings[index] = None;
                }
                state.deferred_default[index] =
                    self.voice.phase == Phase::Connected && update == RouteUpdate::NextConnection;
                *preferred = change.device;
                self.save_voice_preferences(preferences, cx);
            }
            Err(error) => {
                state.error = Some(error);
                cx.notify();
            }
        }
    }

    fn show_voice_device_menu(
        &mut self,
        direction: Direction,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(modal) = &self.modal else { return; };
        if !matches!(&modal.content, ModalContent::Settings(SettingsTab::VoiceVideo)) {
            return;
        }
        let sequence = modal.sequence;
        let state = &self.voice.settings;
        let (devices, saved) = match direction {
            Direction::Input => (&state.devices.input, &state.preferences.input),
            Direction::Output => (&state.devices.output, &state.preferences.output),
        };
        let options = std::iter::once(None)
            .chain(devices.iter().filter(|device| device.id != "default").cloned().map(Some));
        let weak = cx.weak_entity();
        let menu = Menu::build(window, cx, |menu, _, _| {
            options.fold(menu.min_w(px(240.)), |menu, device| {
                let selected = device.as_ref().map(|device| &device.id) == saved.as_ref().map(|device| &device.id);
                let name = device.as_ref().map_or_else(
                    || tr("voice.system_device").to_owned(),
                    |device| device.name.clone(),
                );
                let weak = weak.clone();
                menu.item(Item::new(name).checked(selected).on_click(move |_, window, cx| {
                    let weak = weak.clone();
                    let change = DeviceChange { direction, device: device.clone() };
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            let still_open = view.modal.as_ref().is_some_and(|modal| {
                                modal.sequence == sequence
                                    && matches!(&modal.content, ModalContent::Settings(SettingsTab::VoiceVideo))
                            });
                            if still_open {
                                view.dismiss_context_menu_now(window, cx);
                                view.set_voice_device(change, cx);
                            }
                        });
                    });
                }))
            })
        });
        self.show_context_menu(MenuKind::VoiceDevices, menu, position, window, cx);
    }

    fn voice_device_field(&self, direction: Direction, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let state = &self.voice.settings;
        let (key, title, saved, active) = match direction {
            Direction::Input => ("voice-input", tr("voice.input_device"), &state.preferences.input, &state.routes.input),
            Direction::Output => ("voice-output", tr("voice.output_device"), &state.preferences.output, &state.routes.output),
        };
        let selected = if self.voice.phase == Phase::Connected { active } else { saved };
        let selected_name = selected.as_ref().map_or_else(
            || tr("voice.system_device").to_owned(),
            |device| device.name.clone(),
        );
        let theme = Theme::global(cx);
        let border = theme.colors.border;
        let rate_limited = state.busy(self.voice.phase);
        div().flex().flex_1().flex_col().gap_1().min_w(px(180.))
            .child(div().text_sm().child(title))
            .child(controls::row_button(key)
                .w_full()
                .justify_start()
                .border_1()
                .border_color(border)
                .disabled(rate_limited)
                .child(div().flex().items_center().w_full().gap_2().min_w(px(0.))
                    .child(div().flex_1().min_w(px(0.)).truncate().child(selected_name))
                    .child(Icon::new(IconName::ChevronDown).size(px(16.)).flex_shrink_0()))
                .on_click(cx.listener(move |view, event, window, cx| {
                    view.show_voice_device_menu(direction, controls::menu_position(event), window, cx);
                })))
    }

    pub(in crate::workspace) fn voice_video_body(&self, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let state = &self.voice.settings;
        let colors = Theme::global(cx).colors;
        let busy = state.busy(self.voice.phase);
        let processing = state.preferences.processing;
        div().flex().flex_col().gap_4()
            .child(settings_card(tr("voice.devices"), None, cx)
                .child(controls::switch_row(
                    "voice-microphone-enabled", tr("voice.microphone_enabled"),
                    !state.preferences.microphone_muted, cx,
                )
                .disabled(self.voice.phase == Phase::Connecting)
                .on_click(cx.listener(|view, _, _, cx| {
                    let muted = !view.voice.settings.preferences.microphone_muted;
                    view.set_voice_microphone_muted(muted, cx);
                })))
                .child(div().flex().flex_wrap().gap_3()
                    .child(self.voice_device_field(Direction::Input, cx))
                    .child(self.voice_device_field(Direction::Output, cx)))
                .when(state.deferred_default.iter().any(|pending| *pending), |card| {
                    card.child(div().text_sm().child(tr("voice.default_after_reconnect")))
                })
                .child(div().flex().justify_end().child(
                    controls::labelled_action("refresh-voice-devices",
                        if state.refreshing { tr("common.loading") } else { tr("common.refresh") })
                        .disabled(state.refreshing || busy)
                        .on_click(cx.listener(|view, _, _, cx| view.refresh_voice_devices(cx))),
                ))
                .children(state.warnings.iter().flatten().map(|error| {
                    div().text_sm().text_color(colors.danger).child(error.clone())
                })))
            .child(settings_card(tr("voice.processing"), None, cx)
                .children([
                    ("voice-noise-suppression", tr("voice.noise_suppression"), processing.noise_suppression,
                        MicProcessing { noise_suppression: !processing.noise_suppression, ..processing }),
                    ("voice-echo-cancellation", tr("voice.echo_cancellation"), processing.echo_cancellation,
                        MicProcessing { echo_cancellation: !processing.echo_cancellation, ..processing }),
                    ("voice-auto-gain", tr("voice.auto_gain"), processing.auto_gain,
                        MicProcessing { auto_gain: !processing.auto_gain, ..processing }),
                ].into_iter().map(|(id, label, checked, next)| {
                    controls::switch_row(id, label, checked, cx)
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| view.set_mic_processing(next, cx)))
                })))
            .children(state.error.iter().map(|error| {
                div().text_sm().text_color(colors.danger).child(error.clone())
            }))
            .child(settings_card(tr("voice.video"), tr("common.soon"), cx))
    }
}
