//! Explicit, short local microphone test. No room token or remote server is used.
//! Two in-process peers exercise the device/codec path, with playout muted until
//! the recording is over. PCM is retained only in memory.
use std::{sync::Arc, time::Duration};

use gpui::{div, prelude::*, px, Context};
use gpui_component::{Disableable, Theme};
use livekit::{PlatformAudio, prelude::LocalAudioTrack, rtc_engine::lk_runtime::LkRuntime};
use livekit::webrtc::{
    audio_stream::native::NativeAudioStream,
    ice_candidate::IceCandidate,
    media_stream_track::MediaStreamTrack,
    peer_connection::{PeerConnection, OfferOptions, AnswerOptions},
    peer_connection_factory::{native::PeerConnectionFactoryExt, RtcConfiguration},
};
use tokio::{sync::mpsc, task::AbortHandle};
use tokio_stream::StreamExt;

use super::{Phase, settings::{AudioPreferences, input_level_percent}};
use crate::{locale::tr, workspace::{Workspace, controls,
    media_player_backend::{Worker, Phase as PlayerPhase}, media_player_format::Format}};

const RATE: u32 = 48_000;
const SAMPLE_COUNT: usize = RATE as usize * 5;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum TestPhase {
    #[default]
    Idle,
    Preparing,
    Recording,
    Playing,
}

#[derive(Default)]
pub(super) struct MicrophoneTest {
    generation: u64,
    phase: TestPhase,
    task: Option<AbortHandle>,
    level: Option<u8>,
    sample: Option<RecordedSample>,
    error: Option<String>,
}

impl MicrophoneTest {
    pub(super) fn active(&self) -> bool { self.phase != TestPhase::Idle }

    pub(super) fn recording_level(&self) -> Option<u8> {
        if self.phase == TestPhase::Recording { self.level } else { None }
    }

    pub(super) fn clear(&mut self) -> bool {
        let changed = self.active() || self.sample.is_some() || self.error.is_some();
        self.generation = self.generation.wrapping_add(1);
        if let Some(task) = self.task.take() { task.abort(); }
        self.phase = TestPhase::Idle;
        self.level = None;
        self.sample = None;
        self.error = None;
        changed
    }
}

impl Drop for MicrophoneTest {
    fn drop(&mut self) { self.clear(); }
}

// Keep cleanup synchronous and scoped even if the async task is aborted.
struct Recording {
    audio: PlatformAudio,
    runtime: Arc<LkRuntime>,
    previous_playout: bool,
}
impl Drop for Recording {
    fn drop(&mut self) {
        let _ = self.audio.stop_recording();
        self.runtime.pc_factory().set_adm_playout_enabled(self.previous_playout);
    }
}

struct Peer(PeerConnection);
impl Drop for Peer {
    fn drop(&mut self) { self.0.close(); }
}

fn wav(samples: &[i16]) -> Vec<u8> {
    let len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&len.to_le_bytes());
    for &sample in samples { bytes.extend_from_slice(&sample.to_le_bytes()); }
    bytes
}

fn rms(samples: &[i16]) -> Option<f64> {
    if samples.is_empty() { return None; }
    let mean = samples.iter().map(|&s| (f64::from(s) / 32768.).powi(2)).sum::<f64>() / samples.len() as f64;
    Some(mean.sqrt())
}

// Analysis of decoded PCM, not raw ADC input: WebRTC and Opus may change peaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SignalReport {
    rms_db: Option<i32>,
    peak_db: Option<i32>,
    near_full_scale: usize,
    full_scale: usize,
}

fn dbfs(level: f64) -> Option<i32> {
    (level.is_finite() && level > 0.).then(|| (20. * level.log10()).round().clamp(-96., 0.) as i32)
}

impl SignalReport {
    fn from_pcm(samples: &[i16]) -> Self {
        let mut peak = 0;
        let mut near_full_scale = 0;
        let mut full_scale = 0;
        // -1 dBFS (rounded upwards to the nearest integer PCM amplitude).
        const NEAR_FULL_SCALE: i32 = 29_205;
        for &sample in samples {
            let magnitude = i32::from(sample).abs();
            peak = peak.max(magnitude);
            near_full_scale += (magnitude >= NEAR_FULL_SCALE) as usize;
            full_scale += (sample == i16::MIN || sample == i16::MAX) as usize;
        }
        Self {
            rms_db: rms(samples).and_then(dbfs),
            peak_db: dbfs(f64::from(peak) / 32768.),
            near_full_scale,
            full_scale,
        }
    }

    fn advice(self) -> &'static str {
        if self.full_scale > 0 { "voice.test_signal_saturated" }
        else if self.near_full_scale > 0 { "voice.test_signal_hot" }
        else if self.peak_db.is_none() { "voice.test_signal_silent" }
        else if self.peak_db.is_some_and(|db| db < -30) { "voice.test_signal_quiet" }
        else { "voice.test_signal_normal" }
    }
}

struct RecordedSample {
    audio: Arc<Vec<u8>>,
    report: SignalReport,
}

impl RecordedSample {
    fn from_pcm(samples: &[i16]) -> Self {
        Self { audio: Arc::new(wav(samples)), report: SignalReport::from_pcm(samples) }
    }
}

fn display_db(db: Option<i32>) -> String {
    db.map_or_else(|| tr("voice.test_silence_db").to_owned(), |db| crate::locale::tf!("voice.level_db", db = db))
}

enum Update {
    Recording,
    Level(Option<u8>),
    Recorded(Result<RecordedSample, String>),
    Played(Result<(), String>),
}

async fn forward_candidate(
    (from_sender, mid, index, sdp): (bool, String, i32, String),
    sender: &Peer,
    receiver: &Peer,
) -> Result<(), String> {
    let candidate = IceCandidate::parse(&mid, index, &sdp).map_err(|e| e.to_string())?;
    let peer = if from_sender { &receiver.0 } else { &sender.0 };
    peer.add_ice_candidate(candidate).await.map_err(|e| e.to_string())
}

async fn record(preferences: AudioPreferences, events: &mpsc::UnboundedSender<Update>) -> Result<RecordedSample, String> {
    let audio = PlatformAudio::new().map_err(|e| e.to_string())?;
    let (_routes, warnings) = preferences.apply(&audio);
    if let Some(error) = &warnings[0] { return Err(error.clone()); }
    let runtime = LkRuntime::instance();
    let previous_playout = runtime.pc_factory().adm_playout_enabled();
    // Synthetic playout still pumps decoded PCM to the audio sink but never
    // opens the physical speaker. Restore the ADM before releasing its lock.
    let _recording = Recording { audio, runtime: runtime.clone(), previous_playout };
    runtime.pc_factory().set_adm_playout_enabled(false);
    // No STUN/TURN or external signaling. Candidates are exchanged only with
    // the other peer created here, never a remote user or a room.
    let sender = Peer(runtime.pc_factory().create_peer_connection(RtcConfiguration::default()).map_err(|e| e.to_string())?);
    let receiver = Peer(runtime.pc_factory().create_peer_connection(RtcConfiguration::default()).map_err(|e| e.to_string())?);
    let (candidate_tx, mut candidates) = mpsc::unbounded_channel::<(bool, String, i32, String)>();
    let tx = candidate_tx.clone();
    sender.0.on_ice_candidate(Some(Box::new(move |c| {
        let _ = tx.send((true, c.sdp_mid(), c.sdp_mline_index(), c.candidate()));
    })));
    receiver.0.on_ice_candidate(Some(Box::new(move |c| {
        let _ = candidate_tx.send((false, c.sdp_mid(), c.sdp_mline_index(), c.candidate()));
    })));
    let (track_tx, mut tracks) = mpsc::unbounded_channel();
    receiver.0.on_track(Some(Box::new(move |event| {
        if let MediaStreamTrack::Audio(track) = event.track {
            let _ = track_tx.send(track);
        }
    })));
    let microphone = LocalAudioTrack::create_device_audio_track("microphone-test", preferences.processing.into());
    let _sender = sender.0.add_track(microphone.rtc_track().into(), &["microphone-test"]).map_err(|e| e.to_string())?;
    let offer = sender.0.create_offer(OfferOptions::default()).await.map_err(|e| e.to_string())?;
    sender.0.set_local_description(offer.clone()).await.map_err(|e| e.to_string())?;
    receiver.0.set_remote_description(offer).await.map_err(|e| e.to_string())?;
    let answer = receiver.0.create_answer(AnswerOptions::default()).await.map_err(|e| e.to_string())?;
    receiver.0.set_local_description(answer.clone()).await.map_err(|e| e.to_string())?;
    sender.0.set_remote_description(answer).await.map_err(|e| e.to_string())?;
    // Send the candidates even if the SDK defers its track callback until ICE
    // is established. The negotiated sender starts platform capture itself.
    let track = loop {
        tokio::select! {
            track = tracks.recv() => break track.ok_or_else(|| tr("voice.test_no_samples").to_owned())?,
            Some(candidate) = candidates.recv() => forward_candidate(candidate, &sender, &receiver).await?,
        }
    };
    let mut stream = NativeAudioStream::new(track, RATE as i32, 1);
    let mut samples = Vec::with_capacity(SAMPLE_COUNT);
    let mut meter_samples = 0;
    let mut reading = false;
    // Five seconds of PCM, with the outer timeout bounding failed/stalled drivers.
    while samples.len() < SAMPLE_COUNT {
        tokio::select! {
            Some(candidate) = candidates.recv() => forward_candidate(candidate, &sender, &receiver).await?,
            frame = stream.next() => {
                let frame = frame.ok_or_else(|| tr("voice.test_no_samples").to_owned())?;
                if frame.sample_rate != RATE || frame.num_channels != 1 || frame.data.is_empty() { continue; }
                if !reading {
                    reading = true;
                    let _ = events.send(Update::Recording);
                }
                let remaining = SAMPLE_COUNT - samples.len();
                let count = frame.data.len().min(remaining);
                samples.extend_from_slice(&frame.data[..count]);
                meter_samples += count;
                if meter_samples >= RATE as usize / 5 {
                    meter_samples = 0;
                    let _ = events.send(Update::Level(input_level_percent(rms(&samples[samples.len().saturating_sub(RATE as usize / 5)..]))));
                }
            }
        }
    }
    Ok(RecordedSample::from_pcm(&samples))
}

async fn play(sample: Arc<Vec<u8>>) -> Result<(), String> {
    let fail = || tr("voice.test_play_failed").to_owned();
    let format = Format::for_media(&postline_core::Media { mime: "audio/wav".into(), ..Default::default() }).ok_or_else(|| fail())?;
    let worker = Worker::start(format, sample, false, false).map_err(|_| fail())?;
    let mut updates = worker.updates();
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let (status, _) = worker.snapshot();
            if matches!(status.phase, PlayerPhase::Failed | PlayerPhase::MissingLibrary) { return Err(fail()); }
            if status.ended { return Ok(()); }
            updates.changed().await.map_err(|_| fail())?;
        }
    }).await.map_err(|_| fail())?
}

impl Workspace {
    pub(crate) fn clear_microphone_test(&mut self, cx: &mut Context<Self>) {
        if self.voice.settings.microphone_test.clear() { cx.notify(); }
    }

    fn microphone_test_updates(&self, generation: u64, mut events: mpsc::UnboundedReceiver<Update>, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            while let Some(event) = events.recv().await {
                let _ = view.update(cx, |view, cx| {
                    let test = &mut view.voice.settings.microphone_test;
                    if test.generation != generation { return; }
                    match event {
                        Update::Recording => test.phase = TestPhase::Recording,
                        Update::Level(level) => test.level = level,
                        Update::Recorded(result) => {
                            test.phase = TestPhase::Idle;
                            test.task = None;
                            test.level = None;
                            match result {
                                Ok(sample) => test.sample = Some(sample),
                                Err(error) => test.error = Some(crate::locale::tf!("voice.test_failed", error = error)),
                            }
                        }
                        Update::Played(result) => {
                            test.phase = TestPhase::Idle;
                            test.task = None;
                            test.error = result.err();
                        }
                    }
                    cx.notify();
                });
            }
        }).detach();
    }

    fn record_microphone_test(&mut self, cx: &mut Context<Self>) {
        let settings = &mut self.voice.settings;
        if self.voice.phase != Phase::Disconnected || settings.refreshing || settings.switching || settings.applying_processing || settings.microphone_test.active() { return; }
        let preferences = settings.preferences.clone();
        let test = &mut settings.microphone_test;
        test.clear();
        let generation = test.generation;
        test.phase = TestPhase::Preparing;
        let audio_session = self.voice.audio_session.clone();
        let (tx, rx) = mpsc::unbounded_channel();
        test.task = Some(self.runtime.spawn(async move {
            let result = match audio_session.try_lock() {
                Ok(_guard) => tokio::time::timeout(Duration::from_secs(15), record(preferences, &tx))
                    .await.unwrap_or_else(|_| Err(tr("voice.test_no_samples").to_owned())),
                Err(_) => Err(tr("voice.device_change_unavailable").to_owned()),
            };
            let _ = tx.send(Update::Recorded(result));
        }).abort_handle());
        self.microphone_test_updates(generation, rx, cx);
        cx.notify();
    }

    fn play_microphone_test(&mut self, cx: &mut Context<Self>) {
        let settings = &mut self.voice.settings;
        let test = &mut settings.microphone_test;
        if self.voice.phase != Phase::Disconnected || settings.refreshing || settings.switching || settings.applying_processing || test.active() { return; }
        let Some(sample) = test.sample.as_ref().map(|sample| sample.audio.clone()) else { return; };
        test.error = None;
        test.generation = test.generation.wrapping_add(1);
        let generation = test.generation;
        test.phase = TestPhase::Playing;
        let (tx, rx) = mpsc::unbounded_channel();
        let audio_session = self.voice.audio_session.clone();
        test.task = Some(self.runtime.spawn(async move {
            let result = match audio_session.try_lock() {
                Ok(_guard) => play(sample).await,
                Err(_) => Err(tr("voice.device_change_unavailable").to_owned()),
            };
            let _ = tx.send(Update::Played(result));
        }).abort_handle());
        self.microphone_test_updates(generation, rx, cx);
        cx.notify();
    }

    pub(super) fn microphone_test_body(&self, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let settings = &self.voice.settings;
        let test = &settings.microphone_test;
        let allowed = self.voice.phase == Phase::Disconnected;
        let colors = Theme::global(cx).colors;
        let label = match test.phase {
            TestPhase::Preparing => "voice.test_preparing",
            TestPhase::Recording => "voice.test_recording",
            TestPhase::Playing => "voice.test_playing",
            TestPhase::Idle if test.sample.is_some() => "voice.test_ready",
            TestPhase::Idle => "voice.test_hint",
        };
        crate::workspace::modals::settings_card(tr("voice.test_title"), Some(tr("voice.test_hint")), cx)
            .when(!allowed, |card| card.child(div().text_sm().child(tr("voice.test_unavailable"))))
            .when(allowed && (test.active() || test.sample.is_some()), |card| card.child(div().text_sm().child(tr(label))))
            .child(div().w_full().min_w(px(0.)).flex().flex_wrap().gap_2()
                .when(test.active(), |row| row.child(controls::labelled_action("mic-test-stop", tr("voice.test_cancel"))
                    .on_click(cx.listener(|view, _, _, cx| view.clear_microphone_test(cx)))))
                .when(!test.active(), |row| row.child(controls::labelled_action("mic-test-record", tr("voice.test_record"))
                    .disabled(!allowed || settings.refreshing || settings.switching || settings.applying_processing)
                    .on_click(cx.listener(|view, _, _, cx| view.record_microphone_test(cx)))))
                .when(!test.active() && test.sample.is_some(), |row| row
                    .child(controls::labelled_action("mic-test-play", tr("voice.test_play"))
                        .disabled(!allowed || settings.refreshing || settings.switching || settings.applying_processing)
                        .on_click(cx.listener(|view, _, _, cx| view.play_microphone_test(cx))))
                    .child(controls::labelled_action("mic-test-discard", tr("voice.test_discard"))
                        .on_click(cx.listener(|view, _, _, cx| view.clear_microphone_test(cx))))))
            .children(test.sample.as_ref().map(|sample| {
                let report = sample.report;
                div().flex().flex_col().gap_2().min_w(px(0.))
                    .child(div().flex().flex_wrap().gap_3()
                        .child(div().text_sm().child(crate::locale::tf!("voice.test_rms", level = display_db(report.rms_db))))
                        .child(div().text_sm().child(crate::locale::tf!("voice.test_peak", level = display_db(report.peak_db)))))
                    .child(div().text_sm().child(crate::locale::tf!("voice.test_near_full_scale", count = report.near_full_scale)))
                    .child(div().text_sm().child(crate::locale::tf!("voice.test_full_scale", count = report.full_scale)))
                    .child(div().text_sm().text_color(if report.near_full_scale > 0 { colors.danger } else { colors.muted_foreground })
                        .child(tr(report.advice())))
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.test_signal_hint")))
            }))
            .children(test.error.iter().map(|error| div().text_sm().text_color(colors.danger).child(error.clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_is_mono_pcm_with_exact_length() {
        let bytes = wav(&[-32768, 0, 32767]);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), RATE);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 6);
        assert_eq!(bytes.len(), 50);
        assert_eq!(&bytes[44..46], &(-32768i16).to_le_bytes());
    }

    #[test]
    fn rms_handles_silence_full_scale_and_empty_input() {
        assert_eq!(rms(&[]), None);
        assert_eq!(rms(&[0, 0]), Some(0.));
        assert_eq!(rms(&[-32768, -32768]), Some(1.));
        assert_eq!(rms(&[16384, -16384]), Some(0.5));
    }

    #[test]
    fn pcm_report_distinguishes_silence_quiet_and_near_full_scale() {
        let silence = SignalReport::from_pcm(&[0, 0]);
        assert_eq!(silence.rms_db, None);
        assert_eq!(silence.peak_db, None);
        assert_eq!(silence.advice(), "voice.test_signal_silent");
        assert_eq!(SignalReport::from_pcm(&[100, -100]).advice(), "voice.test_signal_quiet");
        let half_scale = SignalReport::from_pcm(&[16384, -16384]);
        assert_eq!(half_scale.rms_db, Some(-6));
        assert_eq!(half_scale.peak_db, Some(-6));
        assert_eq!(half_scale.advice(), "voice.test_signal_normal");
        let hot = SignalReport::from_pcm(&[29204, -29205, 32766, -32767]);
        assert_eq!(hot.near_full_scale, 3);
        assert_eq!(hot.full_scale, 0);
        assert_eq!(hot.advice(), "voice.test_signal_hot");
        let saturated = SignalReport::from_pcm(&[i16::MIN, i16::MAX, 0]);
        assert_eq!(saturated.full_scale, 2);
        assert_eq!(saturated.peak_db, Some(0));
        assert_eq!(saturated.advice(), "voice.test_signal_saturated");
    }

    #[test]
    fn level_is_only_exposed_during_recording() {
        let mut test = MicrophoneTest::default();
        test.level = Some(75);
        assert_eq!(test.recording_level(), None);
        test.phase = TestPhase::Recording;
        assert_eq!(test.recording_level(), Some(75));
        test.phase = TestPhase::Playing;
        assert_eq!(test.recording_level(), None);
        test.clear();
        assert_eq!(test.recording_level(), None);
    }

    #[test]
    fn clearing_sample_invalidates_pending_updates() {
        let mut test = MicrophoneTest::default();
        test.sample = Some(RecordedSample::from_pcm(&[1]));
        let generation = test.generation;
        assert!(test.clear());
        assert_ne!(test.generation, generation);
        assert!(test.sample.is_none());
        assert!(!test.active());
    }
}
