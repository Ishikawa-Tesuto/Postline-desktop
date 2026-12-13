use std::{
    cell::RefCell,
    io,
    path::{Path, PathBuf},
    sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex},
};

use gpui::{div, prelude::*, px, Context, Entity, Pixels, Point, Window};
use gpui_component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_component::button::ButtonVariants;
use gpui_component::{Disableable, Icon, IconName, Selectable, Theme};
use livekit::webrtc::audio_source::AudioSourceOptions;
use livekit::rtc_engine::lk_runtime::LkRuntime;
use livekit::webrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use livekit::{PlatformAudio, PlayoutDeviceId, RecordingDeviceId};
use serde::{Deserialize, Serialize};

use super::{activity, Command, Phase};
use livekit::prelude::{ConnectionQuality, TrackSource};
use livekit::options::{AudioEncoding, TrackPublishOptions};
use crate::locale::tr;
use crate::ui::menu::{Item, Menu};
use crate::workspace::{controls, menus::MenuKind, modals::{settings_card, ModalContent, SettingsTab}, Workspace};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
}

#[cfg(target_os = "windows")]
fn windows_default_output() -> Option<String> {
    extern "C" {
        fn postline_wasapi_default_output(out: *mut u16, capacity: usize) -> usize;
    }
    let mut buffer = [0u16; 512];
    // The adapter writes at most capacity UTF-16 units and retains no pointer.
    let len = unsafe { postline_wasapi_default_output(buffer.as_mut_ptr(), buffer.len()) };
    if len == 0 { return None; }
    String::from_utf16(buffer.get(..len)?).ok()
}

impl Device {
    // PulseAudio exposes a movable "default: <endpoint>" alias. Index zero
    // alone is not evidence that a device represents the system default.
    fn system_default(&self) -> bool {
        self.id == "default" || (self.id == "index:0"
            && self.name.split_once(':').is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case("default")))
    }

    fn default_route(devices: &[Self]) -> Option<&Self> {
        devices.iter().find(|d| d.id == "default")
            .or_else(|| devices.iter().find(|d| d.system_default()))
    }

    fn stable_id(id: &str) -> bool {
        !id.is_empty() && !id.starts_with("index:")
    }

    fn valid_id(id: &str) -> bool {
        Self::stable_id(id) || id.strip_prefix("index:")
            .is_some_and(|index| index.parse::<u16>().is_ok())
    }

    // WebRTC synthesizes index:N on backends without GUIDs. Never restore
    // such a device using its old index: hot-plug can reorder the list.
    fn resolve<'a>(&self, devices: &'a [Self]) -> Option<&'a Self> {
        if !Self::valid_id(&self.id) || self.name.trim().is_empty() {
            return None;
        }
        if self.system_default() {
            return Self::default_route(devices);
        }
        let mut matches = devices.iter().filter(|candidate| {
            if Self::stable_id(&self.id) {
                candidate.id == self.id
            } else {
                candidate.name == self.name
            }
        });
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct AudioPreferences {
    input: Option<Device>,
    output: Option<Device>,
    pub(super) microphone_muted: bool,
    pub(super) participant_volumes: std::collections::BTreeMap<String, std::collections::BTreeMap<String, u8>>,
    pub(super) screen_volumes: std::collections::BTreeMap<String, std::collections::BTreeMap<String, u8>>,
    #[serde(flatten)]
    pub(super) processing: MicProcessing,
    pub(super) encoding: VoiceEncoding,
    pub(super) output_volume: u8,
    pub(super) speech_threshold_db: i8,
}

impl Default for AudioPreferences {
    fn default() -> Self {
        Self {
            input: None,
            output: None,
            // A new installation never publishes audible speech without consent.
            microphone_muted: true,
            participant_volumes: Default::default(),
            screen_volumes: Default::default(),
            processing: MicProcessing::default(),
            encoding: VoiceEncoding::default(),
            output_volume: 100,
            speech_threshold_db: activity::DEFAULT_THRESHOLD_DB,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum VoiceQuality {
    Economy,
    #[default]
    Balanced,
    High,
}

impl VoiceQuality {
    const ALL: [Self; 3] = [Self::Economy, Self::Balanced, Self::High];

    fn bitrate(self) -> u64 {
        match self {
            Self::Economy => 24_000,
            Self::Balanced => 64_000,
            Self::High => 96_000,
        }
    }

    fn label(self) -> &'static str {
        tr(match self {
            Self::Economy => "voice.quality_economy",
            Self::Balanced => "voice.quality_balanced",
            Self::High => "voice.quality_high",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct VoiceEncoding {
    quality: VoiceQuality,
    dtx: bool,
    red: bool,
}

impl Default for VoiceEncoding {
    fn default() -> Self {
        Self { quality: VoiceQuality::Balanced, dtx: true, red: true }
    }
}

impl VoiceEncoding {
    pub(super) fn publish_options(self) -> TrackPublishOptions {
        TrackPublishOptions {
            source: TrackSource::Microphone,
            audio_encoding: Some(AudioEncoding { max_bitrate: self.quality.bitrate() }),
            dtx: self.dtx,
            red: self.red,
            ..Default::default()
        }
    }
}

/// Software playback attenuation, independent of OS device volume and mute/deafen.
pub(super) fn playback_gain(user: u8, output: u8) -> f64 {
    f64::from(user.min(100)) * f64::from(output.min(100)) / 10_000.
}

/// Map linear WebRTC audioLevel to a readable -60..0 dBFS scale.
/// Quantization limits UI changes; this is a level meter, not a clipping detector.
pub(super) fn input_level_percent(level: Option<f64>) -> Option<u8> {
    level.filter(|level| level.is_finite() && *level >= 0.)
        .map(|level| {
            let db = 20. * level.clamp(0.001, 1.).log10();
            (((db + 60.) / 3.).round() as u8).min(20) * 5
        })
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
    fn write(&self, path: &Path, revision: u64, latest_write: &Mutex<u64>, latest_requested: &AtomicU64) -> io::Result<()> {
        // Blocking tasks may start out of order. An older snapshot must
        // never replace a newer microphone, device or processing choice.
        let mut latest = latest_write.lock()
            .map_err(|_| io::Error::other("voice settings writer failed"))?;
        // Continuous volume adjustments can queue many snapshots. Skip
        // superseded work before opening a file or doing an fsync.
        if revision <= *latest || revision < latest_requested.load(Ordering::Acquire) {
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
        let available = AudioDevices::list(audio);
        if let Some(preferred) = self.input.as_ref() {
            match preferred.resolve(&available.input) {
                Some(device) => match audio.set_recording_device(&RecordingDeviceId::from_unchecked_guid(&device.id)) {
                    Ok(()) => routes.input = Some(device.clone()),
                    Err(error) => warnings[0] = Some(crate::locale::tf!("voice.device_selection_failed", name = preferred.name.as_str(), error = error)),
                },
                None => warnings[0] = Some(crate::locale::tf!("voice.device_selection_failed", name = preferred.name.as_str(), error = tr("voice.device_disconnected"))),
            }
        }
        if let Some(preferred) = self.output.as_ref().filter(|d| !d.system_default()) {
            match preferred.resolve(&available.output) {
                Some(device) => match audio.set_playout_device(&PlayoutDeviceId::from_unchecked_guid(&device.id)) {
                    Ok(()) => routes.output = Some(device.clone()),
                    Err(error) => warnings[1] = Some(crate::locale::tf!("voice.device_selection_failed", name = preferred.name.as_str(), error = error)),
                },
                None => warnings[1] = Some(crate::locale::tf!("voice.device_selection_failed", name = preferred.name.as_str(), error = tr("voice.device_disconnected"))),
            }
        }
        // The native audio module can outlive a call and retain its old selection.
        if routes.output.is_none() {
            if let Some(default) = available.system_route(Direction::Output) {
                if let Err(error) = audio.set_playout_device(&PlayoutDeviceId::from_unchecked_guid(&default.id)) {
                    let failure = crate::locale::tf!("voice.device_selection_failed", name = default.name.as_str(), error = error);
                    warnings[1] = Some(match warnings[1].take() {
                        Some(previous) => format!("{previous} {failure}"),
                        None => failure,
                    });
                }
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

// Only used for a live call. LiveKit's switch_playout_device only starts
// playback when it was initialized on entry. A failed switch can leave it
// uninitialized, so recovery must explicitly reopen and start the endpoint.
fn reopen_output(audio: &PlatformAudio, id: &str) -> Result<(), String> {
    let runtime = LkRuntime::instance();
    let factory = runtime.pc_factory();
    if factory.playout_is_initialized() && !factory.stop_playout() {
        return Err(tr("voice.device_change_unavailable").into());
    }
    audio.set_playout_device(&PlayoutDeviceId::from_unchecked_guid(id))
        .map_err(|error| error.to_string())?;
    if !factory.init_playout() || !factory.start_playout() {
        factory.stop_playout();
        return Err(tr("voice.output_start_failed").into());
    }
    Ok(())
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
        self.switch_route(devices, available.system_route(self.direction), current, |id| match self.direction {
            Direction::Input => audio.switch_recording_device(&RecordingDeviceId::from_unchecked_guid(id)).map_err(|error| error.to_string()),
            Direction::Output => reopen_output(audio, id),
        })
    }

    fn switch_route<E: std::fmt::Display>(
        &self,
        devices: &[Device],
        default: Option<&Device>,
        current: &mut Option<Device>,
        mut switch: impl FnMut(&str) -> Result<(), E>,
    ) -> Result<RouteUpdate, String> {
        if self.direction == Direction::Input && *current == self.device && self.device.as_ref().is_none_or(|device| {
            Device::stable_id(&device.id) && device.resolve(devices).is_some()
        }) {
            return Ok(RouteUpdate::Applied);
        }
        let choice = match self.device.as_ref() {
            Some(preferred) => preferred.resolve(devices)
                .ok_or_else(|| tr("voice.device_disconnected").to_owned())?,
            None => match default {
                Some(default) => default,
                None => return Ok(RouteUpdate::NextConnection),
            },
        };
        if let Err(error) = switch(&choice.id) {
            let previous = current.as_ref().and_then(|device| device.resolve(devices)).or(default);
            let recovered = previous.is_some_and(|device| switch(&device.id).is_ok());
            let mut message = crate::locale::tf!("voice.device_selection_failed", name = choice.name.as_str(), error = error);
            if !recovered {
                message.push(' ');
                message.push_str(tr("voice.device_recovery_failed"));
            }
            return Err(message);
        }
        *current = self.device.as_ref().map(|_| (*choice).clone());
        Ok(RouteUpdate::Applied)
    }
}

#[derive(Debug, Default)]
pub(super) struct AudioDevices {
    input: Vec<Device>,
    output: Vec<Device>,
    system_output_id: Option<String>,
}

impl AudioDevices {
    fn system_route(&self, direction: Direction) -> Option<&Device> {
        match direction {
            Direction::Input => Device::default_route(&self.input),
            Direction::Output => self.system_output_id.as_deref()
                .and_then(|id| self.output.iter().find(|d| d.id.eq_ignore_ascii_case(id)))
                .or_else(|| Device::default_route(&self.output)),
        }
    }

    fn system_label(&self, direction: Direction) -> String {
        let label = tr("voice.system_device");
        let Some(device) = self.system_route(direction) else { return label.to_owned() };
        let name = if device.system_default() {
            device.name.split_once(':').map_or("", |(_, name)| name.trim())
        } else {
            device.name.as_str()
        };
        if name.is_empty() { label.to_owned() } else { format!("{label} · {name}") }
    }


    fn collect_devices(devices: impl IntoIterator<Item = (String, String)>) -> Vec<Device> {
        let mut seen = std::collections::BTreeSet::new();
        devices.into_iter().filter_map(|(id, name)| {
            (Device::valid_id(&id) && !name.trim().is_empty() && seen.insert(id.clone()))
                .then_some(Device { id, name })
        }).collect()
    }

    pub(super) fn list(audio: &PlatformAudio) -> Self {
        Self {
            #[cfg(target_os = "windows")]
            system_output_id: windows_default_output(),
            #[cfg(not(target_os = "windows"))]
            system_output_id: None,
            input: Self::collect_devices(audio.recording_devices().map(|device| (device.id.as_str().to_owned(), device.name))),
            output: Self::collect_devices(audio.playout_devices().map(|device| (device.id.as_str().to_owned(), device.name))),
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
        assert!(preferences.microphone_muted);
        assert_eq!(preferences.output_volume, 100);
        assert_eq!(preferences.speech_threshold_db, activity::DEFAULT_THRESHOLD_DB);
        assert_eq!(preferences.encoding, VoiceEncoding::default());
        assert_eq!(preferences.processing, MicProcessing::default());
    }

    #[test]
    fn quality_settings_map_to_the_published_audio_track() {
        for (quality, bitrate) in VoiceQuality::ALL.into_iter().zip([24_000, 64_000, 96_000]) {
            let encoding = VoiceEncoding { quality, dtx: false, red: true };
            let options = encoding.publish_options();
            assert_eq!(options.audio_encoding.unwrap().max_bitrate, bitrate);
            assert_eq!(options.source, TrackSource::Microphone);
            assert!(!options.dtx && options.red);
            let restored: VoiceEncoding = serde_json::from_slice(&serde_json::to_vec(&encoding).unwrap()).unwrap();
            assert_eq!(restored, encoding);
        }
        let legacy: AudioPreferences = serde_json::from_str(r#"{"microphone_muted":false,"noise_suppression":false}"#).unwrap();
        assert!(!legacy.microphone_muted && !legacy.processing.noise_suppression);
        assert_eq!(legacy.encoding.publish_options().audio_encoding.unwrap().max_bitrate, 64_000);
    }

    #[test]
    fn output_volume_composes_with_participant_attenuation() {
        assert_eq!(playback_gain(100, 100), 1.);
        assert_eq!(playback_gain(50, 50), 0.25);
        assert_eq!(playback_gain(100, 0), 0.);
        assert_eq!(playback_gain(0, 100), 0.);
        assert_eq!(playback_gain(255, 255), 1.);
    }

    #[test]
    fn microphone_meter_handles_unavailable_invalid_and_clipped_values() {
        assert_eq!(input_level_percent(None), None);
        assert_eq!(input_level_percent(Some(f64::NAN)), None);
        assert_eq!(input_level_percent(Some(-0.2)), None);
        assert_eq!(input_level_percent(Some(0.)), Some(0));
        assert_eq!(input_level_percent(Some(0.01)), Some(35));
        assert_eq!(input_level_percent(Some(0.1)), Some(65));
        assert_eq!(input_level_percent(Some(2.)), Some(100));
    }

    #[test]
    fn saved_device_identity_and_processing_choices_survive_a_round_trip() {
        let input = Device { id: "input-guid".into(), name: "USB microphone".into() };
        let mut preferences: AudioPreferences =
            serde_json::from_str(r#"{"noise_suppression":false,"auto_gain":false}"#).unwrap();
        assert!(preferences.screen_volumes.is_empty());
        preferences.input = Some(input.clone());
        preferences.speech_threshold_db = -45;
        preferences.participant_volumes.entry("account-one".into()).or_default().insert("listener".into(), 25);
        preferences.participant_volumes.entry("account-two".into()).or_default().insert("listener".into(), 75);
        preferences.screen_volumes.entry("account-one".into()).or_default().insert("listener".into(), 80);
        preferences.screen_volumes.entry("account-two".into()).or_default().insert("listener".into(), 0);
        let restored: AudioPreferences = serde_json::from_slice(&serde_json::to_vec(&preferences).unwrap()).unwrap();
        assert_eq!(restored.input, Some(input));
        assert_eq!(restored.speech_threshold_db, -45);
        assert_eq!(restored.participant_volumes["account-one"]["listener"], 25);
        assert_eq!(restored.participant_volumes["account-two"]["listener"], 75);
        assert_eq!(restored.screen_volumes["account-one"]["listener"], 80);
        assert_eq!(restored.screen_volumes["account-two"]["listener"], 0);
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
        let latest_requested = AtomicU64::default();
        let unmuted = AudioPreferences { microphone_muted: false, ..AudioPreferences::default() };
        let muted = AudioPreferences {
            microphone_muted: true,
            ..unmuted.clone()
        };

        muted.write(&path, 2, &latest_write, &latest_requested).unwrap();
        unmuted.write(&path, 1, &latest_write, &latest_requested).unwrap();
        let loaded: AudioPreferences = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(loaded.microphone_muted);

        unmuted.write(&path, 3, &latest_write, &latest_requested).unwrap();
        let loaded: AudioPreferences = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(!loaded.microphone_muted);
    }

    #[test]
    fn superseded_volume_snapshots_are_skipped_before_writing() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("voice-audio.json");
        let latest_write = Mutex::default();
        let latest_requested = AtomicU64::new(3);
        let old = AudioPreferences { output_volume: 10, ..AudioPreferences::default() };
        let new = AudioPreferences { output_volume: 81, ..AudioPreferences::default() };
        old.write(&path, 1, &latest_write, &latest_requested).unwrap();
        old.write(&path, 2, &latest_write, &latest_requested).unwrap();
        assert!(!path.exists());
        new.write(&path, 3, &latest_write, &latest_requested).unwrap();
        old.write(&path, 2, &latest_write, &latest_requested).unwrap();
        let loaded: AudioPreferences = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(loaded.output_volume, 81);
    }

    #[test]
    fn hot_switch_commits_only_an_available_device_that_the_driver_accepts() {
        let old = Device { id: "old".into(), name: "Old".into() };
        let new = Device { id: "new".into(), name: "New".into() };
        let change = DeviceChange { direction: Direction::Output, device: Some(new.clone()) };
        let mut active = Some(old.clone());
        assert!(change.switch_route(&[old.clone()], None, &mut active, |_| -> Result<(), &str> {
            panic!("a disconnected device must not reach the driver")
        }).is_err());

        let mut attempted = Vec::new();
        let result = change.switch_route(&[old.clone(), new.clone()], None, &mut active, |id| {
            attempted.push(id.to_owned());
            if id == "new" { Err("device error") } else { Ok(()) }
        });
        assert!(result.is_err());
        assert_eq!(attempted, ["new", "old"]);
        assert_eq!(active, Some(old.clone()));

        assert_eq!(change.switch_route(&[old, new.clone()], None, &mut active, |_| Ok::<_, &str>(())), Ok(RouteUpdate::Applied));
        assert_eq!(active, Some(new));
    }

    #[test]
    fn enumeration_keeps_indexed_and_guid_devices() {
        let devices = AudioDevices::collect_devices([
            ("index:0".into(), "Microphone".into()),
            ("guid-usb".into(), "USB".into()),
            ("guid-usb".into(), "USB alias".into()),
            ("index:3".into(), "Virtual microphone".into()),
            ("index:bad".into(), "Invalid".into()),
            ("index:4".into(), "".into()),
            ("".into(), "Missing ID".into()),
        ]);
        assert_eq!(devices.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["index:0", "guid-usb", "index:3"]);
    }

    #[test]
    fn indexed_preferences_follow_unique_name_not_stale_index() {
        let preferred = Device { id: "index:1".into(), name: "USB mic".into() };
        let wrong = Device { id: "index:1".into(), name: "Other mic".into() };
        let moved = Device { id: "index:3".into(), name: "USB mic".into() };
        let devices = [wrong.clone(), moved.clone()];
        assert_eq!(preferred.resolve(&devices), Some(&moved));
        assert!(preferred.resolve(&[wrong]).is_none());
        let mut active = None;
        let change = DeviceChange { direction: Direction::Input, device: Some(preferred.clone()) };
        assert_eq!(change.switch_route(&devices, None, &mut active, |id| {
            assert_eq!(id, "index:3");
            Ok::<_, &str>(())
        }), Ok(RouteUpdate::Applied));
        assert_eq!(active, Some(moved.clone()));
        let duplicate = Device { id: "index:4".into(), name: preferred.name.clone() };
        assert!(preferred.resolve(&[moved, duplicate]).is_none());
    }

    #[test]
    fn guid_preferences_survive_renaming_and_do_not_match_names_of_other_guids() {
        let saved = Device { id: "guid-a".into(), name: "Old name".into() };
        let renamed = Device { id: "guid-a".into(), name: "New name".into() };
        let other = Device { id: "guid-b".into(), name: "Old name".into() };
        assert_eq!(saved.resolve(&[renamed.clone(), other.clone()]), Some(&renamed));
        assert!(saved.resolve(&[other]).is_none());
    }

    #[test]
    fn windows_output_uses_endpoint_id_and_keeps_manual_selection() {
        let speakers = Device { id: "communications".into(), name: "Speakers".into() };
        let headphones = Device { id: "endpoint-A".into(), name: "MiniFuse 1".into() };
        let mut devices = AudioDevices {
            output: vec![speakers.clone(), headphones.clone()],
            system_output_id: Some("endpoint-a".into()),
            ..Default::default()
        };
        let default = devices.system_route(Direction::Output);
        assert_eq!(default, Some(&headphones));
        let mut active = Some(speakers.clone());
        let mut selected = Vec::new();
        for device in [None, Some(speakers)] {
            let change = DeviceChange { direction: Direction::Output, device };
            let result = change.switch_route(&devices.output, default, &mut active, |id| {
                selected.push(id.to_owned());
                Ok::<_, &str>(())
            });
            assert_eq!(result, Ok(RouteUpdate::Applied));
        }
        assert_eq!(selected, ["endpoint-A", "communications"]);
        devices.system_output_id = Some("unplugged".into());
        assert!(devices.system_route(Direction::Output).is_none());
    }

    #[test]
    fn indexed_system_output_tracks_the_alias_not_the_old_headset() {
        let saved = Device { id: "index:0".into(), name: "default: USB headset".into() };
        let current = Device { id: "index:0".into(), name: "default: Speakers".into() };
        let physical = Device { id: "index:0".into(), name: "Speakers".into() };
        assert_eq!(saved.resolve(std::slice::from_ref(&current)), Some(&current));
        assert!(Device::default_route(&[physical]).is_none());
        let change = DeviceChange { direction: Direction::Output, device: None };
        let mut calls = Vec::new();
        let mut active = None;
        assert_eq!(change.switch_route(std::slice::from_ref(&current), Device::default_route(std::slice::from_ref(&current)), &mut active, |id| {
            calls.push(id.to_owned());
            Ok::<_, &str>(())
        }), Ok(RouteUpdate::Applied));
        assert_eq!(calls, ["index:0"]);
    }

    #[test]
    fn reselecting_a_silent_usb_output_reopens_it_even_with_an_unchanged_guid() {
        let card = Device { id: "usb".into(), name: "Headphones".into() };
        let mut active = Some(card.clone());
        let change = DeviceChange { direction: Direction::Output, device: active.clone() };
        let mut attempts = 0;
        let result = change.switch_route(&[card], None, &mut active, |_| {
            attempts += 1;
            if attempts == 1 { Err("initialization failed") } else { Ok(()) }
        });
        assert!(result.is_err());
        assert_eq!(attempts, 2);
    }

    #[test]
    fn system_default_defers_only_when_there_is_no_default_route_in_the_driver_list() {
        let explicit = Device { id: "usb".into(), name: "USB".into() };
        let change = DeviceChange { direction: Direction::Input, device: None };
        let mut active = Some(explicit.clone());
        assert_eq!(change.switch_route(&[explicit.clone()], None, &mut active, |_| -> Result<(), &str> {
            panic!("index zero must not be treated as system default")
        }), Ok(RouteUpdate::NextConnection));
        assert_eq!(active, Some(explicit.clone()));
        let default = Device { id: "default".into(), name: "System".into() };
        assert_eq!(change.switch_route(&[explicit, default.clone()], Some(&default), &mut active, |id| {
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
    pub(super) devices_scanned: bool,
    pub(super) switching: bool,
    pub(super) applying_processing: bool,
    pub(super) routes: AudioRoutes,
    pub(super) deferred_default: [bool; 2],
    pub(super) active_encoding: Option<VoiceEncoding>,
    pub(super) input_level: Option<u8>,
    pub(super) connection_quality: Option<ConnectionQuality>,
    pub(super) reconnecting: bool,
    advanced_open: bool,
    pub(super) microphone_test: super::microphone_test::MicrophoneTest,
    output_slider: RefCell<Option<Entity<SliderState>>>,
    threshold_slider: RefCell<Option<Entity<SliderState>>>,
    save_revision: u64,
    latest_write: Arc<Mutex<u64>>,
    latest_requested: Arc<AtomicU64>,
    error: Option<String>,
}

impl VoiceSettings {
    pub(super) fn quality_label(&self) -> &'static str {
        if self.reconnecting {
            tr("voice.connection_reconnecting")
        } else {
            tr(match self.connection_quality {
                Some(ConnectionQuality::Excellent) => "voice.connection_excellent",
                Some(ConnectionQuality::Good) => "voice.connection_good",
                Some(ConnectionQuality::Poor) => "voice.connection_poor",
                Some(ConnectionQuality::Lost) => "voice.connection_lost",
                None => "voice.connection_unavailable",
            })
        }
    }

    fn busy(&self, phase: Phase) -> bool {
        self.switching || self.applying_processing || self.microphone_test.active() || phase == Phase::Connecting
    }

    pub(super) fn load() -> Self {
        let result = settings_path()
            .and_then(std::fs::read)
            .and_then(|bytes| serde_json::from_slice::<AudioPreferences>(&bytes).map_err(io::Error::other));
        match result {
            Ok(mut preferences) => {
                for route in [&mut preferences.input, &mut preferences.output] {
                    if route.as_ref().is_some_and(Device::system_default) {
                        *route = None;
                    }
                }
                preferences.speech_threshold_db = activity::clamp_threshold(preferences.speech_threshold_db);
                Self { preferences, ..Self::default() }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => Self {
                error: Some(crate::locale::tf!("voice.settings_read_error", error = error)),
                ..Self::default()
            },
        }
    }
}

impl Workspace {
    pub(in crate::workspace) fn refresh_voice_devices(&mut self, cx: &mut Context<Self>) {
        if self.voice.settings.refreshing || self.voice.settings.busy(self.voice.phase) {
            return;
        }
        self.voice.settings.error = None;
        if self.voice.phase == Phase::Connected {
            self.voice.settings.refreshing = self.voice.commands.as_ref()
                .is_some_and(|commands| commands.send(Command::RefreshDevices).is_ok());
            if !self.voice.settings.refreshing {
                self.voice.settings.error = Some(tr("voice.device_change_unavailable").into());
            }
            cx.notify();
            return;
        }
        self.voice.settings.refreshing = true;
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
                    Ok(Ok(devices)) => {
                        settings.devices = devices;
                        settings.devices_scanned = true;
                    }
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
        let latest_requested = settings.latest_requested.clone();
        latest_requested.store(revision, Ordering::Release);
        let request = self.runtime.spawn_blocking(move || {
            preferences.write(&settings_path()?, revision, &latest_write, &latest_requested)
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
            self.voice.settings.microphone_test.clear();
            self.finish_device_switch(change, Ok(RouteUpdate::NextConnection), cx);
        }
    }

    fn set_voice_encoding(&mut self, encoding: VoiceEncoding, cx: &mut Context<Self>) {
        if self.voice.settings.busy(self.voice.phase) || self.voice.settings.preferences.encoding == encoding {
            return;
        }
        let mut preferences = self.voice.settings.preferences.clone();
        preferences.encoding = encoding;
        self.save_voice_preferences(preferences, cx);
    }

    // Keep the entity across workspace renders (including incoming voice stats).
    fn voice_output_slider(&self, cx: &mut Context<Self>) -> Entity<SliderState> {
        if let Some(slider) = self.voice.settings.output_slider.borrow().as_ref() {
            return slider.clone();
        }
        let percent = self.voice.settings.preferences.output_volume.min(100);
        let slider = cx.new(|_| SliderState::new().step(1.).default_value(f32::from(percent)));
        cx.subscribe(&slider, |view, source, event: &SliderEvent, cx| {
            if !view.voice.settings.output_slider.borrow().as_ref().is_some_and(|current| current == &source) {
                return;
            }
            if let SliderEvent::Change(SliderValue::Single(value)) = event {
                view.set_voice_output_volume(value.round().clamp(0., 100.) as u8, cx);
            }
        }).detach();
        *self.voice.settings.output_slider.borrow_mut() = Some(slider.clone());
        slider
    }

    fn voice_threshold_slider(&self, cx: &mut Context<Self>) -> Entity<SliderState> {
        if let Some(slider) = self.voice.settings.threshold_slider.borrow().as_ref() {
            return slider.clone();
        }
        let db = activity::clamp_threshold(self.voice.settings.preferences.speech_threshold_db);
        let slider = cx.new(|_| SliderState::new()
            .min(f32::from(activity::MIN_THRESHOLD_DB)).max(f32::from(activity::MAX_THRESHOLD_DB))
            .step(1.).default_value(f32::from(db)));
        cx.subscribe(&slider, |view, source, event: &SliderEvent, cx| {
            if !view.voice.settings.threshold_slider.borrow().as_ref().is_some_and(|current| current == &source) {
                return;
            }
            if let SliderEvent::Change(SliderValue::Single(value)) = event {
                view.set_voice_threshold(value.round() as i8, cx);
            }
        }).detach();
        *self.voice.settings.threshold_slider.borrow_mut() = Some(slider.clone());
        slider
    }

    fn set_voice_threshold(&mut self, db: i8, cx: &mut Context<Self>) {
        let db = activity::clamp_threshold(db);
        if self.voice.settings.preferences.speech_threshold_db == db { return; }
        if self.voice.settings.busy(self.voice.phase) {
            self.voice.settings.threshold_slider.get_mut().take();
            cx.notify();
            return;
        }
        if self.voice.phase == Phase::Connected && !self.voice.commands.as_ref().is_some_and(|commands| {
            commands.send(Command::SpeechThreshold(db)).is_ok()
        }) {
            self.voice.settings.threshold_slider.get_mut().take();
            self.voice.settings.error = Some(tr("voice.processing_change_unavailable").into());
            cx.notify();
            return;
        }
        let mut preferences = self.voice.settings.preferences.clone();
        preferences.speech_threshold_db = db;
        self.save_voice_preferences(preferences, cx);
    }

    fn set_voice_output_volume(&mut self, percent: u8, cx: &mut Context<Self>) {
        let percent = percent.min(100);
        if self.voice.settings.preferences.output_volume == percent {
            return;
        }
        if self.voice.settings.busy(self.voice.phase) {
            self.voice.settings.output_slider.get_mut().take();
            cx.notify();
            return;
        }
        if self.voice.phase == Phase::Connected && !self.voice.commands.as_ref().is_some_and(|commands| {
            commands.send(Command::OutputVolume(percent)).is_ok()
        }) {
            self.voice.settings.output_slider.get_mut().take();
            self.voice.settings.error = Some(tr("voice.processing_change_unavailable").into());
            cx.notify();
            return;
        }
        let mut preferences = self.voice.settings.preferences.clone();
        preferences.output_volume = percent;
        self.save_voice_preferences(preferences, cx);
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
            self.voice.settings.microphone_test.clear();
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

    pub(super) fn device_arrow(&self, input: bool, cx: &Context<Self>) -> impl IntoElement {
        let (id, label, direction) = if input {
            ("mic-route", tr("voice.input_device"), Direction::Input)
        } else {
            ("output-route", tr("voice.output_device"), Direction::Output)
        };
        let state = &self.voice.settings;
        let route = if input { &state.routes.input } else { &state.routes.output };
        let current = route.as_ref().map(|device| device.name.clone())
            .unwrap_or_else(|| state.devices.system_label(direction));
        let index = usize::from(!input);
        let warning = state.error.as_deref().or(state.warnings[index].as_deref())
            .or_else(|| state.deferred_default[index].then(|| tr("voice.default_after_reconnect")));
        let mut hint = format!("{label} · {current}");
        if let Some(message) = warning { hint.push_str(&format!(" · {message}")); }
        crate::ui::controls::Button::new(id).ghost().compact().p_0()
            .w(px(20.)).h(px(32.)).flex_shrink_0()
            .tooltip(hint)
            .when(warning.is_some(), |button| button.text_color(Theme::global(cx).colors.danger))
            .disabled(self.voice.phase != Phase::Connected || self.voice.settings.busy(self.voice.phase))
            .child(Icon::new(IconName::ChevronUp).size(px(14.)))
            .on_click(cx.listener(move |view, event, window, cx| {
                view.show_voice_device_menu(direction, controls::menu_position(event), window, cx);
            }))
    }

    fn show_voice_device_menu(
        &mut self,
        direction: Direction,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sequence = match &self.modal {
            Some(modal) if matches!(modal.content, ModalContent::Settings(SettingsTab::VoiceVideo)) => Some(modal.sequence),
            None if self.voice.phase == Phase::Connected => None,
            _ => return,
        };
        let generation = self.voice.generation;
        let state = &self.voice.settings;
        let (devices, saved) = match direction {
            Direction::Input => (&state.devices.input, &state.preferences.input),
            Direction::Output => (&state.devices.output, &state.preferences.output),
        };
        let resolved_saved = saved.as_ref().and_then(|device| device.resolve(devices));
        let options = std::iter::once(None)
            .chain(devices.iter().filter(|device| !device.system_default()).cloned().map(Some));
        let weak = cx.weak_entity();
        let menu = Menu::build(window, cx, |menu, _, _| {
            let menu = options.fold(menu.min_w(px(240.)), |menu, device| {
                let selected = match device.as_ref() {
                    None => saved.is_none(),
                    Some(device) => resolved_saved == Some(device),
                };
                let ambiguous = device.as_ref().is_some_and(|device| device.resolve(devices).is_none());
                let name = device.as_ref().map_or_else(
                    || state.devices.system_label(direction),
                    |device| if ambiguous {
                        format!("{} ({})", device.name, tr("voice.device_ambiguous"))
                    } else { device.name.clone() },
                );
                let weak = weak.clone();
                menu.item(Item::new(name).symbol(match direction {
                    Direction::Input => crate::server_icons::MIC,
                    Direction::Output => crate::server_icons::HEADPHONES,
                }).checked(selected).disabled(ambiguous).on_click(move |_, window, cx| {
                    let weak = weak.clone();
                    let change = DeviceChange { direction, device: device.clone() };
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            let still_open = match sequence {
                                Some(sequence) => view.modal.as_ref().is_some_and(|modal| {
                                    modal.sequence == sequence && !modal.is_closing()
                                        && matches!(modal.content, ModalContent::Settings(SettingsTab::VoiceVideo))
                                }),
                                None => view.modal.is_none() && view.voice.phase == Phase::Connected
                                    && view.voice.generation == generation,
                            };
                            if still_open {
                                view.dismiss_context_menu_now(window, cx);
                                view.set_voice_device(change, cx);
                            }
                        });
                    });
                }))
            });
            if sequence.is_some() { return menu; }
            menu.separator().item(Item::new(tr("common.refresh")).disabled(state.refreshing)
                .on_click(move |_, window, cx| {
                    let weak = weak.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            if view.voice.generation == generation && view.voice.phase == Phase::Connected {
                                view.dismiss_context_menu_now(window, cx);
                                view.refresh_voice_devices(cx);
                            }
                        });
                    });
                }))
        });
        self.show_context_menu(MenuKind::VoiceDevices { input: matches!(direction, Direction::Input) }, menu, position, window, cx);
    }

    fn voice_device_field(&self, direction: Direction, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let state = &self.voice.settings;
        let (key, title, saved, active, devices) = match direction {
            Direction::Input => ("voice-input", tr("voice.input_device"), &state.preferences.input, &state.routes.input, &state.devices.input),
            Direction::Output => ("voice-output", tr("voice.output_device"), &state.preferences.output, &state.routes.output, &state.devices.output),
        };
        let selected = if self.voice.phase == Phase::Connected { active } else { saved };
        let selected_name = selected.as_ref().map_or_else(
            || state.devices.system_label(direction),
            |device| device.name.clone(),
        );
        let colors = Theme::global(cx).colors;
        let border = colors.border;
        let rate_limited = state.busy(self.voice.phase) || state.refreshing;
        let empty = state.devices_scanned && devices.is_empty();
        let missing = state.devices_scanned && selected.as_ref().is_some_and(|device| device.resolve(devices).is_none());
        // A definite preferred basis makes the device pair wrap as a unit.
        // min_w(0) also allows one field to fit a very narrow settings pane.
        div().flex().flex_col().flex_grow().flex_shrink().flex_basis(px(220.)).min_w(px(0.)).gap_1()
            .child(div().text_xs().text_color(colors.muted_foreground).child(title))
            .child(controls::row_button(key)
                .tooltip(selected_name.clone())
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
            .when(empty, |field| field.child(div().text_sm().text_color(colors.muted_foreground)
                .child(tr("voice.no_devices_found"))))
            .when(missing, |field| field.child(div().text_sm().text_color(colors.danger)
                .child(tr("voice.device_disconnected"))))
    }

    pub(in crate::workspace) fn voice_video_body(&self, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let state = &self.voice.settings;
        let colors = Theme::global(cx).colors;
        let busy = state.busy(self.voice.phase);
        let processing = state.preferences.processing;
        let encoding = state.preferences.encoding;
        let output_volume = state.preferences.output_volume.min(100);
        let output_slider = self.voice_output_slider(cx);
        let threshold = activity::clamp_threshold(state.preferences.speech_threshold_db);
        let threshold_slider = self.voice_threshold_slider(cx);
        let level = if self.voice.phase == Phase::Connected && !self.voice.microphone_muted && !state.reconnecting {
            state.input_level
        } else { state.microphone_test.recording_level() };
        let quality = match self.voice.network {
            Some(sample) => format!("{} · {}", state.quality_label(), sample.label()),
            None => state.quality_label().to_owned(),
        };
        let radius = Theme::global(cx).radius.min(px(5.));
        div().w_full().min_w(px(0.)).flex().flex_col().gap_4()
            .children(state.error.iter().map(|error| {
                div().text_sm().text_color(colors.danger).child(error.clone())
            }))
            .child(settings_card(tr("voice.devices"), None, cx)
                .child(div().w_full().min_w(px(0.)).flex().flex_wrap().gap_3()
                    .child(self.voice_device_field(Direction::Input, cx))
                    .child(self.voice_device_field(Direction::Output, cx)))
                .child(controls::switch_row(
                    "voice-microphone-enabled", tr("voice.microphone_enabled"),
                    !state.preferences.microphone_muted, cx,
                )
                .disabled(self.voice.phase == Phase::Connecting || state.microphone_test.active())
                .on_click(cx.listener(|view, _, _, cx| {
                    let muted = !view.voice.settings.preferences.microphone_muted;
                    view.set_voice_microphone_muted(muted, cx);
                })))
                .when(state.deferred_default.iter().any(|pending| *pending), |card| {
                    card.child(div().text_sm().child(tr("voice.default_after_reconnect")))
                })
                .child(div().flex().justify_end().child(
                    controls::labelled_action("refresh-voice-devices",
                        if state.refreshing && !state.devices_scanned { tr("common.loading") } else { tr("common.refresh") })
                        .disabled(state.refreshing || busy)
                        .on_click(cx.listener(|view, _, _, cx| view.refresh_voice_devices(cx))),
                ))
                .children(state.warnings.iter().flatten().map(|error| {
                    div().text_sm().text_color(colors.danger).child(error.clone())
                }))
                .child(div().w_full().min_w(px(0.)).flex().flex_col().gap_2()
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("voice.output_volume")))
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.output_volume_hint")))
                    .child(div().flex().items_center().gap_3().w_full().min_w(px(0.))
                        .child(div().flex_1().min_w(px(0.)).px(px(8.)).child(
                            Slider::new(&output_slider).horizontal().w_full()
                                .rounded(Theme::global(cx).radius).disabled(busy),
                        ))
                        .child(div().w(px(48.)).flex_shrink_0().text_sm().text_right()
                            .child(format!("{output_volume}%"))))))
            .child(self.microphone_test_body(cx))
            .child(settings_card(tr("voice.video"), Some(if self.voice.phase == Phase::Connected { tr("voice.video_connected_hint") } else { tr("voice.video_controls_hint") }), cx))
            .child(settings_card(tr("voice.speech_threshold"), Some(tr("voice.speech_threshold_hint")), cx)
                .child(div().flex().flex_col().gap_1().w_full().min_w(px(0.))
                    .child(div().flex().items_center().justify_between().gap_2().flex_wrap()
                        .child(div().text_sm().child(tr("voice.level_title")))
                        .child(div().text_sm().flex_shrink_0().child(level.map_or_else(|| tr("voice.level_unavailable").to_owned(), |value| crate::locale::tf!("voice.level_db", db = i32::from(value) * 3 / 5 - 60)))))
                    .child(div().relative().w_full().min_w(px(0.)).h(px(10.)).rounded(radius).bg(colors.border)
                        .child(div().h_full().w(gpui::relative(f32::from(level.unwrap_or(0)) / 100.)).rounded(radius).bg(colors.primary))
                        // The scale of this meter is -60..0 dBFS, like input_level_percent.
                        .child(div().absolute().left(gpui::relative(f32::from(threshold + 60) / 60.))
                            .top(px(0.)).bottom(px(0.)).w(px(2.)).bg(colors.foreground)))
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.level_hint"))))
                .child(div().flex().items_center().gap_3().w_full().min_w(px(0.))
                    .child(div().flex_1().min_w(px(0.)).px(px(8.)).child(
                        Slider::new(&threshold_slider).horizontal().w_full()
                            .rounded(Theme::global(cx).radius).disabled(busy)))
                    .child(div().text_sm().flex_shrink_0().child(crate::locale::tf!("voice.level_db", db = threshold))))
                .child(div().flex().flex_wrap().justify_between().gap_2()
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.threshold_sensitive")))
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.threshold_strict"))))
                .child(div().flex().justify_end().child(controls::labelled_action("voice-threshold-reset", tr("common.reset"))
                    .disabled(busy || threshold == activity::DEFAULT_THRESHOLD_DB)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.voice.settings.threshold_slider.get_mut().take();
                        view.set_voice_threshold(activity::DEFAULT_THRESHOLD_DB, cx);
                    })))))
            .child(settings_card(tr("voice.processing"), Some(tr("voice.processing_hint")), cx)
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
            .child(controls::row_button("voice-advanced-settings")
                .w_full().justify_between().selected(state.advanced_open)
                .child(tr("settings.category_advanced"))
                .child(if state.advanced_open { "▴" } else { "▾" })
                .on_click(cx.listener(|view, _, _, cx| {
                    view.voice.settings.advanced_open = !view.voice.settings.advanced_open;
                    cx.notify();
                })))
            .when(state.advanced_open, |body| body
                .child(settings_card(tr("voice.encoding"), Some(tr("voice.encoding_hint")), cx)
                    .child(controls::segmented_control("voice-quality", VoiceQuality::ALL.into_iter()
                        .map(|quality| (quality.label(), quality == encoding.quality)), cx,
                        |index, button| button.disabled(busy).on_click(cx.listener(move |view, _, _, cx| {
                            let current = view.voice.settings.preferences.encoding;
                            view.set_voice_encoding(VoiceEncoding { quality: VoiceQuality::ALL[index], ..current }, cx);
                        }))))
                    .child(controls::switch_row("voice-dtx", tr("voice.dtx"), encoding.dtx, cx)
                        .disabled(busy).on_click(cx.listener(|view, _, _, cx| {
                            let current = view.voice.settings.preferences.encoding;
                            view.set_voice_encoding(VoiceEncoding { dtx: !current.dtx, ..current }, cx);
                        })))
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.dtx_hint")))
                    .child(controls::switch_row("voice-red", tr("voice.red"), encoding.red, cx)
                        .disabled(busy).on_click(cx.listener(|view, _, _, cx| {
                            let current = view.voice.settings.preferences.encoding;
                            view.set_voice_encoding(VoiceEncoding { red: !current.red, ..current }, cx);
                        })))
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.red_hint")))
                    .when(state.active_encoding.is_some_and(|active| active != encoding), |card| {
                        card.child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.encoding_pending")))
                    }))
                .child(settings_card(tr("voice.diagnostics"), None, cx)
                    .child(div().text_sm().child(crate::locale::tf!("voice.connection_quality", quality = quality)))))
            .child(self.obs_overlay_card(cx))
    }
}

#[test]
#[ignore = "requires a local audio session with input and output devices"]
fn probe_local_audio_routes() {
    let audio = PlatformAudio::new().expect("initialize WebRTC audio");
    let devices = AudioDevices::list(&audio);
    for device in &devices.input {
        let result = audio.set_recording_device(&RecordingDeviceId::from_unchecked_guid(&device.id));
        println!("input {} {} {result:?}", device.id, device.name);
        assert!(result.is_ok());
    }
    for device in &devices.output {
        let result = audio.set_playout_device(&PlayoutDeviceId::from_unchecked_guid(&device.id));
        println!("output {} {} {result:?}", device.id, device.name);
        assert!(result.is_ok());
    }
    assert!(!devices.input.is_empty() && !devices.output.is_empty());
}

#[test]
#[ignore = "opens a silent WebRTC stream on POSTLINE_TEST_OUTPUT"]
fn probe_output_restart() {
    let name = std::env::var("POSTLINE_TEST_OUTPUT").expect("set the exact output name");
    let audio = PlatformAudio::new().expect("initialize WebRTC audio");
    let devices = AudioDevices::list(&audio);
    let output = devices.output.iter().find(|d| d.name == name).expect("output not found");
    let runtime = LkRuntime::instance();
    let factory = runtime.pc_factory();
    for _ in 0..2 {
        reopen_output(&audio, &output.id).expect("open selected output");
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(factory.playout_is_initialized());
    }
    // A failed selection leaves the old stream stopped. Recovery must start it again.
    assert!(reopen_output(&audio, "missing-output-for-test").is_err());
    assert!(!factory.playout_is_initialized());
    reopen_output(&audio, &output.id).expect("recover selected output");
    assert!(factory.playout_is_initialized());
    assert!(factory.stop_playout());
}
