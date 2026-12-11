//! WASAPI process loopback. Native callbacks run on a blocking worker, never GPUI.
use super::screen_audio::Source;
use anyhow::{Context as _, Result, ensure};
use livekit::{options::{AudioEncoding, TrackPublishOptions}, prelude::*, webrtc::{
    audio_frame::AudioFrame,
    audio_source::{AudioSourceOptions, RtcAudioSource, native::NativeAudioSource},
}};
use std::{borrow::Cow, ffi::c_void, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Duration};
use tokio::{sync::{mpsc, watch}, time::timeout};
use crate::locale::tr;

const RATE: u32 = 48_000;
const CHANNELS: u32 = 2;
const SAMPLES: u32 = RATE / 100;
const INTERLEAVED: usize = (SAMPLES * CHANNELS) as usize;
const OLD_WINDOWS: u32 = 0x8007047e; // HRESULT_FROM_WIN32(ERROR_OLD_WIN_VERSION)
const SOURCE_CHANGED: u32 = 0x80070490; // HRESULT_FROM_WIN32(ERROR_NOT_FOUND)

extern "C" {
    fn postline_wasapi_list(context: *mut c_void,
        callback: extern "C" fn(*mut c_void, u32, u64, *const u16, usize)) -> i32;
    fn postline_wasapi_capture(pid: u32, created: u64, context: *mut c_void,
        cancelled: extern "C" fn(*mut c_void) -> i32,
        ready: extern "C" fn(*mut c_void) -> i32,
        pcm: extern "C" fn(*mut c_void, *const i16, u32) -> i32) -> i32;
}

fn check(hr: i32) -> Result<()> {
    if hr >= 0 { return Ok(()); }
    let key = match hr as u32 {
        OLD_WINDOWS => "voice.screen_audio.windows_version",
        SOURCE_CHANGED => "voice.screen_audio.source_changed",
        _ => "voice.screen_audio.windows_unavailable",
    };
    anyhow::bail!("{} (HRESULT 0x{:08X})", tr(key), hr as u32)
}

extern "C" fn add_source(context: *mut c_void, pid: u32, birth: u64, name: *const u16, len: usize) {
    if context.is_null() || name.is_null() || len == 0 || len > 32768 || pid == 0 || birth == 0 { return; }
    // Native list_sources invokes the callback synchronously and never retains these pointers.
    let list = unsafe { &mut *context.cast::<Vec<Source>>() };
    let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(name, len) });
    if pid == std::process::id() || name.to_ascii_lowercase().starts_with("postline") { return; }
    let label = format!("{name} ({pid})");
    list.push(Source { serial: birth, pid, node_name: name, label });
}

pub(super) async fn list() -> Result<Vec<Source>> {
    tokio::task::spawn_blocking(|| {
        let mut sources = Vec::<Source>::new();
        check(unsafe { postline_wasapi_list((&mut sources as *mut Vec<Source>).cast(), add_source) })?;
        sources.sort_by(|a, b| a.label.cmp(&b.label).then(a.pid.cmp(&b.pid)));
        Ok(sources)
    }).await.context(tr("voice.screen_audio.windows_unavailable"))?
}

enum Message { Ready, Frame(Vec<i16>) }
struct Packetizer { partial: Vec<i16> }
impl Packetizer {
    fn new() -> Self { Self { partial: Vec::with_capacity(INTERLEAVED) } }
    // WASAPI may deliver variable-size packets (or silent packets with a null pointer).
    fn push(&mut self, data: Option<&[i16]>, count: usize, mut emit: impl FnMut(Vec<i16>)) {
        let mut offset = 0;
        while offset < count {
            let take = (INTERLEAVED - self.partial.len()).min(count - offset);
            if let Some(data) = data { self.partial.extend_from_slice(&data[offset..offset+take]); }
            else { self.partial.resize(self.partial.len() + take, 0); }
            offset += take;
            if self.partial.len() == INTERLEAVED {
                emit(std::mem::replace(&mut self.partial, Vec::with_capacity(INTERLEAVED)));
            }
        }
    }
}

struct Capture {
    cancel: Arc<AtomicBool>,
    stop: watch::Receiver<bool>,
    sender: mpsc::Sender<Message>,
    packetizer: Packetizer,
}
impl Capture {
    fn cancelled(&self) -> bool { self.cancel.load(Ordering::Acquire) || *self.stop.borrow() || self.stop.has_changed().is_err() || self.sender.is_closed() }
}
struct CancelOnDrop(Arc<AtomicBool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) { self.0.store(true, Ordering::Release); }
}
extern "C" fn cancelled(context: *mut c_void) -> i32 {
    let capture = unsafe { &*context.cast::<Capture>() };
    capture.cancelled() as i32
}
extern "C" fn ready(context: *mut c_void) -> i32 {
    let capture = unsafe { &*context.cast::<Capture>() };
    (!capture.cancelled() && capture.sender.try_send(Message::Ready).is_ok()) as i32
}
extern "C" fn pcm(context: *mut c_void, data: *const i16, frames: u32) -> i32 {
    let capture = unsafe { &mut *context.cast::<Capture>() };
    if capture.cancelled() { return 0; }
    // Reject pathological packet sizes rather than trust an unbounded allocation.
    if frames > RATE * 2 { return 0; }
    let count = frames as usize * CHANNELS as usize;
    let data = if data.is_null() { None } else { Some(unsafe { std::slice::from_raw_parts(data, count) }) };
    let sender = &capture.sender;
    capture.packetizer.push(data, count, |frame| {
        // Bounded queue: discard on congestion rather than block the native capture worker.
        let _ = sender.try_send(Message::Frame(frame));
    });
    (!capture.cancelled()) as i32
}

pub(super) async fn publish(selected: Source, participant: LocalParticipant, mut stop: watch::Receiver<bool>) -> Result<()> {
    if *stop.borrow() { return Ok(()); }
    let cancel = Arc::new(AtomicBool::new(false));
    let guard = CancelOnDrop(cancel.clone());
    let (sender, mut frames) = mpsc::channel(4);
    let worker_stop = stop.clone();
    let worker = tokio::task::spawn_blocking(move || {
        let mut capture = Capture { cancel, stop: worker_stop, sender, packetizer: Packetizer::new() };
        check(unsafe { postline_wasapi_capture(selected.pid, selected.serial,
            (&mut capture as *mut Capture).cast(), cancelled, ready, pcm) })
    });
    let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, CHANNELS, 40);
    let mut publication = None;
    let result: Result<()> = async {
        let started = tokio::select! {
            biased;
            _ = stop.changed() => return Ok(()),
            value = timeout(Duration::from_secs(8), frames.recv()) => value.context(tr("voice.screen_audio.windows_unavailable"))?,
        };
        ensure!(matches!(started, Some(Message::Ready)), "{}", tr("voice.screen_audio.windows_unavailable"));
        if *stop.borrow() { return Ok(()); }
        let track = LocalAudioTrack::create_audio_track("screen-audio", RtcAudioSource::Native(source.clone()));
        publication = Some(participant.publish_track(LocalTrack::Audio(track), TrackPublishOptions {
            source: TrackSource::ScreenshareAudio, stream: "screen".into(),
            audio_encoding: Some(AudioEncoding { max_bitrate: 160_000 }), dtx: false, red: false,
            ..Default::default()
        }).await.context(tr("voice.screen_audio.publish_failed"))?);
        // Drop the pre-publication backlog, bounded at four 10ms frames.
        for _ in 0..4 { if frames.try_recv().is_err() { break; } }
        loop {
            if *stop.borrow() { return Ok(()); }
            let message = tokio::select! {
                biased;
                _ = stop.changed() => return Ok(()),
                value = frames.recv() => value,
            };
            match message {
                Some(Message::Frame(data)) => {
                    let frame = AudioFrame { data: Cow::Owned(data), sample_rate: RATE,
                        num_channels: CHANNELS, samples_per_channel: SAMPLES };
                    tokio::select! {
                        biased;
                        _ = stop.changed() => return Ok(()),
                        value = timeout(Duration::from_secs(2), source.capture_frame(&frame)) => {
                            value.context(tr("voice.screen_audio.publish_failed"))?.context(tr("voice.screen_audio.publish_failed"))?;
                        }
                    }
                }
                Some(Message::Ready) => continue,
                None => return Err(anyhow::anyhow!(tr("voice.screen_audio.no_frames"))),
            }
        }
    }.await;
    drop(guard);
    drop(frames);
    source.clear_buffer();
    if let Some(publication) = publication { let _ = participant.unpublish_track(&publication.sid()).await; }
    let worker_result = worker.await.context(tr("voice.screen_audio.windows_unavailable"))?;
    // Prefer a concrete native HRESULT over a generic closed-channel message.
    worker_result?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn variable_packets_and_silence_form_exact_stereo_frames() {
        let mut packetizer = Packetizer::new();
        let mut frames = Vec::new();
        packetizer.push(Some(&[3; 400]), 400, |f| frames.push(f));
        assert!(frames.is_empty());
        packetizer.push(None, 1520, |f| frames.push(f));
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].len(), INTERLEAVED);
        assert!(frames[0][..400].iter().all(|v| *v == 3));
        assert!(frames[0][400..].iter().chain(frames[1].iter()).all(|v| *v == 0));
        assert!(packetizer.partial.is_empty());
    }
    #[test]
    fn cancellation_guard_stops_native_worker() {
        let cancel = Arc::new(AtomicBool::new(false));
        drop(CancelOnDrop(cancel.clone()));
        assert!(cancel.load(Ordering::Acquire));
    }
}
