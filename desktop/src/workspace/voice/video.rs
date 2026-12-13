use std::{
    process::Stdio,
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use gpui::{App, Context, FontWeight, ObjectFit, Render, RenderImage, Window, div, img, prelude::*, px};
use gpui_component::{button::ButtonVariants, Disableable, Selectable, Theme};
use livekit::{
    options::{TrackPublishOptions, VideoEncoding},
    prelude::*,
    webrtc::{
        desktop_capturer::{
            CaptureError, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
            DesktopFrame,
        },
        native::yuv_helper::argb_to_i420,
        video_frame::{
            I420Buffer, VideoBuffer, VideoFormatType, VideoFrame, VideoRotation,
            native::VideoFrameBufferExt,
        },
        video_source::{RtcVideoSource, VideoResolution, native::NativeVideoSource},
        video_stream::native::NativeVideoStream,
    },
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    sync::{mpsc, watch},
};

use super::{Command, Event, Phase, Workspace, screen_audio};
use crate::{locale::tr, server_icons::MONITOR, workspace::{controls, modals::ModalContent}};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Camera,
    Screen,
}

impl Kind {
    pub(super) fn local_feed_id(self) -> &'static str {
        match self {
            Self::Camera => "local:camera",
            Self::Screen => "local:screen",
        }
    }

    fn source(self) -> TrackSource {
        match self {
            Self::Camera => TrackSource::Camera,
            Self::Screen => TrackSource::Screenshare,
        }
    }

    fn label(self) -> &'static str {
        tr(match self {
            Self::Camera => "voice.camera",
            Self::Screen => "voice.share_screen",
        })
    }
}

// Keep only portable metadata in the UI. Native capturers are created and
// destroyed on the worker thread and never moved into the Workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceKind {
    Screen,
    Window,
}

impl SourceKind {
    fn capture_type(self) -> DesktopCaptureSourceType {
        match self {
            Self::Screen => DesktopCaptureSourceType::Screen,
            Self::Window => DesktopCaptureSourceType::Window,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ScreenSource {
    kind: SourceKind,
    id: u64,
    title: String,
    display_id: i64,
    number: usize,
}

impl ScreenSource {
    fn name(&self) -> String {
        if self.kind == SourceKind::Screen && self.id == u64::MAX {
            return tr("voice.screen_picker.all_screens").into();
        }
        if !self.title.trim().is_empty() {
            return self.title.clone();
        }
        match self.kind {
            SourceKind::Screen => crate::locale::tf!("voice.screen_picker.screen_number", number = self.number),
            SourceKind::Window => crate::locale::tf!("voice.screen_picker.window_number", number = self.number),
        }
    }

    fn matches(&self, id: u64, display_id: i64, title: &str) -> bool {
        // Revalidate the identity after the user confirms. If a window closed,
        // was replaced, or was renamed, ask the user to select it again.
        self.id == id && self.display_id == display_id && self.title == title
    }
}

const SCREEN_FPS: u32 = 30;
const SCREEN_FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / SCREEN_FPS as u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScreenQuality {
    #[default]
    Hd,
    FullHd,
}

impl ScreenQuality {
    const ALL: [Self; 2] = [Self::Hd, Self::FullHd];

    fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Hd => (1280, 720),
            Self::FullHd => (1920, 1080),
        }
    }

    fn label(self) -> &'static str {
        tr(match self {
            Self::Hd => "voice.screen_picker.quality_hd",
            Self::FullHd => "voice.screen_picker.quality_full_hd",
        })
    }

    fn encoding(self) -> VideoEncoding {
        VideoEncoding {
            max_bitrate: match self {
                Self::Hd => 2_000_000,
                Self::FullHd => 4_000_000,
            },
            max_framerate: SCREEN_FPS as f64,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum ScreenTarget {
    SystemPicker(ScreenQuality, Option<screen_audio::Source>),
    Explicit(ScreenSource, ScreenQuality, Option<screen_audio::Source>),
}

impl ScreenTarget {
    fn quality(&self) -> ScreenQuality {
        match self {
            Self::SystemPicker(quality, _) | Self::Explicit(_, quality, _) => *quality,
        }
    }

    fn audio(&self) -> Option<&screen_audio::Source> {
        match self {
            Self::SystemPicker(_, audio) | Self::Explicit(_, _, audio) => audio.as_ref(),
        }
    }
}

pub(in crate::workspace) struct ScreenPicker {
    generation: u64,
    system: bool,
    system_error: Option<String>,
    category: SourceKind,
    sources: Option<Vec<ScreenSource>>,
    selected: Option<ScreenSource>,
    quality: ScreenQuality,
    audio_sources: Option<Vec<screen_audio::Source>>,
    audio_selected: Option<screen_audio::Source>,
    audio_loading: bool,
    audio_error: Option<String>,
}

fn system_picker() -> bool {
    #[cfg(target_os = "linux")]
    { std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland") }
    #[cfg(target_os = "macos")]
    { true }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    { false }
}

fn new_capturer(source_type: DesktopCaptureSourceType) -> Result<DesktopCapturer> {
    let mut options = DesktopCapturerOptions::new(source_type);
    options.set_include_cursor(true);
    DesktopCapturer::new(options).context(tr("voice.screen_unavailable"))
}

fn list_screen_sources() -> Vec<ScreenSource> {
    let mut sources = Vec::new();
    for kind in [SourceKind::Screen, SourceKind::Window] {
        if let Ok(capturer) = new_capturer(kind.capture_type()) {
            for (index, source) in capturer.get_source_list().into_iter().enumerate() {
                sources.push(ScreenSource {
                    kind,
                    id: source.id(),
                    title: source.title(),
                    display_id: source.display_id(),
                    number: index + 1,
                });
            }
        }
    }
    sources
}

// GIO delivers asynchronous D-Bus replies and signals to the thread-default
// GMainContext. Own that context for the entire capturer lifetime, including
// construction and destruction. Never dispatch unrelated global GLib sources.
// Keep the existing locked dependency graph (GLib is already a native dependency).
#[cfg(target_os = "linux")]
type GlibContext = *mut std::ffi::c_void;
#[cfg(target_os = "linux")]
type GlibContextFn = unsafe extern "C" fn(GlibContext);

#[cfg(target_os = "linux")]
struct PortalEvents {
    _library: libloading::Library,
    context: GlibContext,
    iteration: unsafe extern "C" fn(GlibContext, std::ffi::c_int) -> std::ffi::c_int,
    pop: GlibContextFn,
    unref: GlibContextFn,
}

#[cfg(target_os = "linux")]
impl PortalEvents {
    fn new() -> Result<Self> {
        unsafe {
            let library = libloading::Library::new("libglib-2.0.so.0")
                .context(tr("voice.screen_picker.portal_unavailable"))?;
            let new_context: unsafe extern "C" fn() -> GlibContext = *library.get(b"g_main_context_new\0")
                .context(tr("voice.screen_picker.portal_unavailable"))?;
            let push: GlibContextFn = *library.get(b"g_main_context_push_thread_default\0")
                .context(tr("voice.screen_picker.portal_unavailable"))?;
            let pop: GlibContextFn = *library.get(b"g_main_context_pop_thread_default\0")
                .context(tr("voice.screen_picker.portal_unavailable"))?;
            let unref: GlibContextFn = *library.get(b"g_main_context_unref\0")
                .context(tr("voice.screen_picker.portal_unavailable"))?;
            let iteration = *library.get(b"g_main_context_iteration\0")
                .context(tr("voice.screen_picker.portal_unavailable"))?;
            let context = new_context();
            ensure!(!context.is_null(), "{}", tr("voice.screen_picker.portal_unavailable"));
            push(context);
            Ok(Self { _library: library, context, iteration, pop, unref })
        }
    }

    fn dispatch(&self) {
        for _ in 0..32 {
            if unsafe { (self.iteration)(self.context, 0) } == 0 {
                break;
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for PortalEvents {
    fn drop(&mut self) {
        // The native capturer is dropped before this guard. Do not iterate
        // queued callbacks after the native portal's destruction.
        unsafe {
            (self.pop)(self.context);
            (self.unref)(self.context);
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct FeedInfo {
    pub(super) owner_id: String,
    pub(super) name: String,
    pub(super) kind: Kind,
}

pub(super) struct Feed {
    pub(super) info: FeedInfo,
    image: Option<Arc<RenderImage>>,
}

pub(super) fn live_badge(cx: &App) -> gpui::Div {
    let theme = Theme::global(cx);
    div().flex_shrink_0().px_1().py(px(1.))
        .rounded(theme.radius)
        .border_1().border_color(theme.colors.danger)
        .bg(theme.colors.background)
        .text_color(theme.colors.danger)
        .text_xs().font_weight(FontWeight::SEMIBOLD)
        .child(tr("voice.live_badge"))
}

impl Render for Feed {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Only this entity is notified for each frame, never the Workspace.
        // GPUI overflow masks are rectangular. Round the actual image as well
        // as the background, using the same geometry as the stage tile.
        let radius = crate::appearance::themes::FrameTarget::VoiceTile.current(cx);
        div().relative().size_full().rounded(radius).overflow_hidden().bg(Theme::global(cx).colors.sidebar)
            .children(self.image.as_ref().map(|image| {
                img(image.clone()).absolute().top_0().left_0().size_full()
                    .object_fit(ObjectFit::Contain).rounded(radius)
            }))
    }
}

// A preview never enters the room feed map. Dropping the modal closes the
// one-shot channel, so cancellation and losing the window both fail closed.
#[derive(Debug)]
pub(super) struct CameraGate {
    images: watch::Sender<Option<Arc<RenderImage>>>,
    approval: tokio::sync::oneshot::Receiver<()>,
}

pub(in crate::workspace) struct CameraPreview {
    generation: u64,
    feed: gpui::Entity<Feed>,
    approve: Option<tokio::sync::oneshot::Sender<()>>,
    _reader: gpui::Task<()>,
}

async fn wait_for_camera_approval(
    mut gate: CameraGate,
    frames: &mut mpsc::Receiver<I420Buffer>,
    errors: &mut mpsc::Receiver<anyhow::Error>,
    stop: &mut watch::Receiver<bool>,
) -> Result<bool> {
    let mut ready = false;
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return Ok(false),
            accepted = &mut gate.approval => return Ok(ready && accepted.is_ok()),
            frame = tokio::time::timeout(Duration::from_secs(30), frames.recv()) => {
                let Some(mut buffer) = frame.ok().flatten() else {
                    return Err(errors.try_recv().unwrap_or_else(|_| anyhow::anyhow!(tr("voice.video_no_frames"))));
                };
                if let Some(image) = preview_image(&mut buffer, Kind::Camera) {
                    if gate.images.send(Some(image)).is_err() { return Ok(false); }
                    ready = true;
                }
            }
        }
    }
}

pub(super) struct Publishing {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    finished: Arc<AtomicBool>,
}

impl Publishing {
    pub(super) fn stop(&self) {
        self.stop.send_replace(true);
    }
    pub(super) fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire) || self.task.is_finished()
    }
}

impl Drop for Publishing {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn publish(
    kind: Kind,
    target: Option<ScreenTarget>,
    gate: Option<CameraGate>,
    participant: LocalParticipant,
    events: mpsc::UnboundedSender<Event>,
) -> Publishing {
    let (stop, mut shutdown) = watch::channel(false);
    let finished = Arc::new(AtomicBool::new(false));
    let task_finished = finished.clone();
    let task = tokio::spawn(async move {
        let result = publish_until_stopped(kind, target, gate, participant, &mut shutdown, &events).await;
        if let Err(error) = &result {
            eprintln!("Postline voice: {kind:?} capture failed: {error:#}");
        }
        // The UI can immediately restart after receiving the inactive event.
        task_finished.store(true, Ordering::Release);
        let _ = events.send(Event::VideoStatus(
            kind,
            false,
            result.err().map(|error| error.to_string()),
        ));
    });
    Publishing { stop, task, finished }
}

async fn publish_until_stopped(
    kind: Kind,
    target: Option<ScreenTarget>,
    gate: Option<CameraGate>,
    participant: LocalParticipant,
    stop: &mut watch::Receiver<bool>,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<()> {
    let (sender, mut frames) = mpsc::channel(2);
    let (errors, mut error) = mpsc::channel(1);
    let uses_system_picker = matches!(&target, Some(ScreenTarget::SystemPicker(..)));
    let screen_quality = target.as_ref().map(ScreenTarget::quality);
    let screen_audio_source = target.as_ref().and_then(ScreenTarget::audio).cloned();
    let startup_timeout = if uses_system_picker {
        Duration::from_secs(120)
    } else {
        Duration::from_secs(30)
    };
    if *stop.borrow() { return Ok(()); }
    match kind {
        Kind::Screen => {
            let target = target.context(tr("voice.screen_picker.select_source"))?;
            tokio::task::spawn_blocking(move || {
                if let Err(failure) = capture_screen(target, sender.clone()) {
                    let _ = errors.try_send(failure);
                }
            });
        }
        Kind::Camera => {
            tokio::spawn(async move {
                if let Err(failure) = capture_camera(sender.clone()).await {
                    let _ = errors.try_send(failure);
                }
            });
        }
    }
    if kind == Kind::Camera {
        let gate = gate.context(tr("voice.camera_unavailable"))?;
        if !wait_for_camera_approval(gate, &mut frames, &mut error, stop).await? {
            return Ok(());
        }
        // Never publish frames queued before confirmation.
        for _ in 0..frames.len() { let _ = frames.try_recv(); }
    }
    let initial = tokio::select! {
        biased;
        _ = stop.changed() => return Ok(()),
        result = tokio::time::timeout(startup_timeout, frames.recv()) => {
            result.ok().flatten().ok_or_else(|| error.try_recv().unwrap_or_else(|_| anyhow::anyhow!(tr(if uses_system_picker {
                "voice.screen_picker.portal_timeout"
            } else {
                "voice.video_no_frames"
            }))))?
        }
    };
    if *stop.borrow() { return Ok(()); }
    if let Some(quality) = screen_quality {
        let encoding = quality.encoding();
        eprintln!("Postline voice: screen share {:?}, initial frame {}x{}, target {} FPS, max bitrate {} bps",
            quality, initial.width(), initial.height(), encoding.max_framerate, encoding.max_bitrate);
    }
    let source = NativeVideoSource::new(
        VideoResolution {
            width: initial.width(),
            height: initial.height(),
        },
        kind == Kind::Screen,
    );
    let track = LocalVideoTrack::create_video_track(
        match kind {
            Kind::Camera => "camera",
            Kind::Screen => "screen",
        },
        RtcVideoSource::Native(source.clone()),
    );
    let publication = participant
        .publish_track(
            LocalTrack::Video(track),
            TrackPublishOptions {
                source: kind.source(),
                stream: if kind == Kind::Screen { "screen".into() } else { String::new() },
                video_encoding: screen_quality.map(ScreenQuality::encoding),
                simulcast: false,
                ..Default::default()
            },
        )
        .await?;
    let (audio_stop, audio_shutdown) = watch::channel(false);
    let mut audio_task = screen_audio_source.filter(|_| !*stop.borrow()).map(|selected| {
        tokio::spawn(screen_audio::publish(selected, participant.clone(), audio_shutdown))
    });
    let preview = if !*stop.borrow() {
        let (sender, receiver) = watch::channel(None);
        let _ = events.send(Event::VideoSubscribed(kind.local_feed_id().into(), FeedInfo {
            owner_id: participant.identity().to_string(),
            name: participant.name(),
            kind,
        }, receiver));
        Some(sender)
    } else { None };
    if !*stop.borrow() {
        let _ = events.send(Event::VideoStatus(kind, true, None));
    }
    let mut next = Some(initial);
    let result = loop {
        if *stop.borrow() {
            break Ok(());
        }
        if let Some(buffer) = next.take() {
            let mut frame = VideoFrame::new(VideoRotation::VideoRotation0, buffer);
            source.capture_frame(&frame);
            // Reuse the outgoing frame, after handing it to WebRTC. No second
            // capture or loopback subscription. Keep only the latest preview.
            if let Some(preview) = preview.as_ref().filter(|preview| !preview.is_closed()) {
                if let Some(image) = preview_image(&mut frame.buffer, kind) {
                    let _ = preview.send(Some(image));
                }
            }
        }
        tokio::select! {
            _ = stop.changed() => break Ok(()),
            audio = async {
                match audio_task.as_mut() {
                    Some(task) => task.await,
                    None => std::future::pending().await,
                }
            } => {
                audio_task = None;
                break match audio {
                    Ok(Err(error)) => Err(error),
                    Err(error) => Err(anyhow::anyhow!("{}: {error}", tr("voice.screen_audio.publish_failed"))),
                    Ok(Ok(())) => Err(anyhow::anyhow!(tr("voice.screen_audio.no_frames"))),
                };
            }
            frame = frames.recv() => match frame {
                Some(buffer) => next = Some(buffer),
                None => break Err(error.try_recv().unwrap_or_else(|_| anyhow::anyhow!(tr("voice.video_no_frames")))),
            }
        }
    };
    // Signal audio first, then release capture and wait for its track to be
    // unpublished. Stopping video must not leave application audio running.
    audio_stop.send_replace(true);
    drop(frames);
    drop(preview);
    if let Some(task) = audio_task { let _ = task.await; }
    let _ = participant.unpublish_track(&publication.sid()).await;
    result
}

fn fit_video(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    let scale = (max_width as f64 / width as f64)
        .min(max_height as f64 / height as f64)
        .min(1.);
    (
        ((width as f64 * scale) as u32 & !1).max(2),
        ((height as f64 * scale) as u32 & !1).max(2),
    )
}

fn screen_buffer(frame: &DesktopFrame, quality: ScreenQuality) -> Option<I420Buffer> {
    let (width, height) = (
        u32::try_from(frame.width()).ok()?,
        u32::try_from(frame.height()).ok()?,
    );
    if width < 2 || height < 2 || width > 8192 || height > 8192 || frame.stride() < width * 4 {
        return None;
    }
    let stride = frame.stride();
    if frame.data().len() < (stride as usize * (height as usize - 1) + width as usize * 4) {
        return None;
    }
    let mut buffer = I420Buffer::new(width, height);
    let (sy, su, sv) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    argb_to_i420(
        frame.data(),
        stride,
        y,
        sy,
        u,
        su,
        v,
        sv,
        width as i32,
        height as i32,
    );
    let (max_width, max_height) = quality.dimensions();
    let size = fit_video(width, height, max_width, max_height);
    Some(if size == (width, height) {
        buffer
    } else {
        buffer.scale(size.0 as i32, size.1 as i32)
    })
}

fn capture_screen(target: ScreenTarget, sender: mpsc::Sender<I420Buffer>) -> Result<()> {
    if sender.is_closed() { return Ok(()); }
    let quality = target.quality();
    #[cfg(target_os = "linux")]
    let portal_events = if matches!(&target, ScreenTarget::SystemPicker(..)) {
        Some(PortalEvents::new()?)
    } else {
        None
    };
    let (mut capturer, selected) = match target {
        ScreenTarget::SystemPicker(..) => {
            ensure!(system_picker(), "{}", tr("voice.screen_unavailable"));
            #[cfg(target_os = "linux")]
            {
                eprintln!("Postline voice: opening Wayland ScreenCast portal (XDG_SESSION_TYPE={:?}, WAYLAND_DISPLAY={:?})",
                    std::env::var_os("XDG_SESSION_TYPE"), std::env::var_os("WAYLAND_DISPLAY"));
                (new_capturer(DesktopCaptureSourceType::Generic)
                    .context(tr("voice.screen_picker.portal_unavailable"))?, None)
            }
            #[cfg(target_os = "macos")]
            { (new_capturer(DesktopCaptureSourceType::Screen)?, None) }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            { anyhow::bail!(tr("voice.screen_unavailable")); }
        }
        ScreenTarget::Explicit(source, _, _) => {
            // Never use an X11 fallback in a Wayland session. It could share
            // a different surface than the user intended.
            ensure!(!system_picker(), "{}", tr("voice.screen_unavailable"));
            let capturer = new_capturer(source.kind.capture_type())?;
            let selected = capturer.get_source_list().into_iter()
                .find(|candidate| source.matches(candidate.id(), candidate.display_id(), &candidate.title()))
                .context(tr("voice.screen_picker.source_changed"))?;
            (capturer, Some(selected))
        }
    };
    if sender.is_closed() { return Ok(()); }
    let failed = Arc::new(AtomicBool::new(false));
    let callback_failed = failed.clone();
    let frames = sender.clone();
    let started = capturer.try_start_capture(selected, move |result| match result {
        Ok(frame) => {
            // Skip expensive conversion if the bounded publishing queue is full.
            if let Ok(permit) = frames.try_reserve() {
                if let Some(buffer) = screen_buffer(&frame, quality) {
                    permit.send(buffer);
                }
            }
        }
        Err(CaptureError::Permanent) => {
            callback_failed.store(true, Ordering::Relaxed)
        }
        Err(CaptureError::Temporary) => {}
    });
    ensure!(started, "{}", tr("voice.screen_picker.source_changed"));
    // Use start-to-start deadlines, not a fixed sleep after conversion.
    // Keep servicing GIO while waiting for the next capture or portal response.
    let mut next_frame = Instant::now();
    while !sender.is_closed() {
        #[cfg(target_os = "linux")]
        if let Some(portal_events) = &portal_events {
            portal_events.dispatch();
        }
        ensure!(
            !failed.load(Ordering::Relaxed),
            "{}",
            tr("voice.screen_unavailable")
        );
        let now = Instant::now();
        if now >= next_frame {
            capturer.capture_frame();
            next_frame = next_capture_deadline(next_frame, now);
        }
        let wait = next_frame.saturating_duration_since(Instant::now());
        // Wake promptly for portal replies and cancellation. Do not accumulate
        // catch-up captures if capture/conversion takes longer than one frame.
        std::thread::sleep(wait.min(Duration::from_millis(5)));
    }
    Ok(())
}

fn next_capture_deadline(previous: Instant, now: Instant) -> Instant {
    let scheduled = previous + SCREEN_FRAME_INTERVAL;
    if scheduled <= now { now + SCREEN_FRAME_INTERVAL } else { scheduled }
}

#[cfg(target_os = "windows")]
async fn camera_input() -> Result<(String, String)> {
    let mut probe = tokio::process::Command::new("ffmpeg");
    probe.creation_flags(0x08000000).args([
        "-hide_banner",
        "-list_devices",
        "true",
        "-f",
        "dshow",
        "-i",
        "dummy",
    ]);
    let output = probe.output().await.context(tr("voice.camera_ffmpeg"))?;
    let listing = String::from_utf8_lossy(&output.stderr);
    let device = listing
        .lines()
        .find(|line| line.trim_end().ends_with("(video)"))
        .and_then(|line| line.split('"').nth(1))
        .context(tr("voice.camera_unavailable"))?;
    Ok(("dshow".into(), format!("video={device}")))
}

#[cfg(target_os = "linux")]
async fn camera_input() -> Result<(String, String)> {
    Ok(("v4l2".into(), "/dev/video0".into()))
}

#[cfg(target_os = "macos")]
async fn camera_input() -> Result<(String, String)> {
    Ok(("avfoundation".into(), "default:none".into()))
}

async fn capture_camera(sender: mpsc::Sender<I420Buffer>) -> Result<()> {
    let (backend, input) = camera_input().await?;
    let mut command = tokio::process::Command::new("ffmpeg");
    #[cfg(target_os = "windows")]
    command.creation_flags(0x08000000);
    let mut process = command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-f", &backend, "-i", &input,
               "-an", "-vf", CAMERA_FILTER, "-pix_fmt", "yuv420p", "-f", "yuv4mpegpipe", "pipe:1"])
        .stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn().context(tr("voice.camera_ffmpeg"))?;
    let stdout = process
        .stdout
        .take()
        .context(tr("voice.camera_unavailable"))?;
    tokio::select! {
        _ = sender.closed() => Ok(()),
        result = read_camera_frames(BufReader::new(stdout), &sender) => {
            result.context(tr("voice.camera_unavailable"))
        }
    }
}

// Fit the source's display aspect ratio into the camera bandwidth budget.
// The even dimensions are required for I420. Use square pixels on the wire.
const CAMERA_FILTER: &str =
    "fps=15,scale=w='max(2,2*trunc(min(640,480*dar)/2))':h='max(2,2*trunc(min(480,640/dar)/2))',setsar=1";

fn camera_dimensions(header: &str) -> Option<(u32, u32)> {
    let mut fields = header.split_ascii_whitespace();
    if fields.next()? != "YUV4MPEG2" {
        return None;
    }
    if !fields.clone().any(|field| matches!(field, "C420" | "C420jpeg" | "C420mpeg2" | "C420paldv")) {
        return None;
    }
    let dimension = |tag, limit| {
        let value: u32 = fields.clone().find_map(|field| field.strip_prefix(tag))?.parse().ok()?;
        (value >= 2 && value <= limit && value % 2 == 0).then_some(value)
    };
    Some((dimension('W', 640)?, dimension('H', 480)?))
}

async fn read_camera_frames(
    mut video: impl tokio::io::AsyncBufRead + Unpin,
    sender: &mpsc::Sender<I420Buffer>,
) -> Result<()> {
    let mut header = String::new();
    video.read_line(&mut header).await?;
    let (width, height) = camera_dimensions(&header).context("Invalid camera stream header")?;
    let (w, h) = (width as usize, height as usize);
    let luma_len = w * h;
    let chroma_len = luma_len / 4;
    let mut bytes = vec![0; luma_len + 2 * chroma_len];
    loop {
        header.clear();
        video.read_line(&mut header).await?;
        ensure!(header.split_ascii_whitespace().next() == Some("FRAME"), "Invalid camera frame header");
        video.read_exact(&mut bytes).await?;
        let mut frame = I420Buffer::new(width, height);
        let (y, u, v) = frame.data_mut();
        let (input_y, uv) = bytes.split_at(luma_len);
        let (input_u, input_v) = uv.split_at(chroma_len);
        let (sy, su, sv) = (y.len() / h, u.len() / (h / 2), v.len() / (h / 2));
        for (destination, source, stride, width) in [
            (y, input_y, sy, w),
            (u, input_u, su, w / 2),
            (v, input_v, sv, w / 2),
        ] {
            for (row, input) in destination
                .chunks_mut(stride)
                .zip(source.chunks_exact(width))
            {
                row[..width].copy_from_slice(input);
            }
        }
        if sender.send(frame).await.is_err() {
            return Ok(());
        }
    }
}

fn preview_image(buffer: &mut I420Buffer, kind: Kind) -> Option<Arc<RenderImage>> {
    let (width, height) = (buffer.width(), buffer.height());
    if width < 2 || height < 2 || width > 8192 || height > 8192 { return None; }
    let (max_width, max_height) = match kind {
        Kind::Screen => ScreenQuality::FullHd.dimensions(),
        Kind::Camera => (960, 540),
    };
    let size = fit_video(width, height, max_width, max_height);
    let scaled = (size != (width, height)).then(|| buffer.scale(size.0 as i32, size.1 as i32));
    let pixels_source = scaled.as_ref().unwrap_or(&*buffer);
    let (width, height) = size;
    let mut pixels = vec![0; (width * height * 4) as usize];
    // libyuv ARGB is BGRA in memory on our little-endian desktop targets.
    pixels_source.to_argb(VideoFormatType::ARGB, &mut pixels, width * 4, width as i32, height as i32);
    let image = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
}

pub(super) fn receive(track: RemoteVideoTrack, kind: Kind) -> watch::Receiver<Option<Arc<RenderImage>>> {
    use tokio_stream::StreamExt;
    let (frames, receiver) = watch::channel(None);
    tokio::spawn(async move {
        let mut stream = NativeVideoStream::new(track.rtc_track());
        let mut last = Instant::now() - Duration::from_secs(1);
        loop {
            let next = tokio::select! {
                _ = frames.closed() => break,
                frame = stream.next() => frame,
            };
            let Some(frame) = next else { break };
            // Screen shares are already limited to 30 FPS by the publisher.
            // Avoid throwing away every other frame on small arrival jitter.
            // Preserve the existing camera preview rate.
            if kind == Kind::Camera && last.elapsed() < Duration::from_millis(66) {
                continue;
            }
            last = Instant::now();
            let (width, height) = (frame.buffer.width(), frame.buffer.height());
            if width < 2 || height < 2 || width > 8192 || height > 8192 {
                continue;
            }
            let mut buffer = frame.buffer.to_i420();
            if let Some(image) = preview_image(&mut buffer, kind) {
                let _ = frames.send(Some(image));
            }
        }
    });
    receiver
}

impl Workspace {
    fn open_camera_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.phase != Phase::Connected || self.voice.video_pending.contains(&Kind::Camera)
            || self.voice.video_active.contains(&Kind::Camera) { return; }
        let (images, mut frames) = watch::channel(None);
        let (approve, approval) = tokio::sync::oneshot::channel();
        let command = Command::StartVideo(Kind::Camera, None, Some(CameraGate { images, approval }));
        if !self.voice.commands.as_ref().is_some_and(|tx| tx.send(command).is_ok()) { return; }
        self.voice.video_pending.insert(Kind::Camera);
        self.voice.video_error = None;
        let feed = cx.new(|cx: &mut Context<Feed>| {
            cx.on_release(|feed, cx| {
                if let Some(image) = feed.image.take() { cx.drop_image(image, None); }
            }).detach();
            Feed { info: FeedInfo { owner_id: String::new(), name: String::new(), kind: Kind::Camera }, image: None }
        });
        let weak = feed.downgrade();
        let reader = cx.spawn(async move |entity, cx| {
            while frames.changed().await.is_ok() {
                let image = frames.borrow_and_update().clone();
                let Ok(first) = weak.update(cx, |feed, cx| {
                    let first = feed.image.is_none();
                    if let Some(old) = std::mem::replace(&mut feed.image, image) {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                    first
                }) else { break };
                if first { let _ = entity.update(cx, |_, cx| cx.notify()); }
            }
        });
        self.open_modal(ModalContent::CameraPreview(CameraPreview {
            generation: self.voice.generation, feed, approve: Some(approve), _reader: reader,
        }), window, cx);
    }

    pub(in crate::workspace) fn camera_preview_body(&self, preview: &CameraPreview, cx: &Context<Self>) -> impl IntoElement {
        let connected = self.voice.phase == Phase::Connected && preview.generation == self.voice.generation;
        let ready = connected && preview.feed.read(cx).image.is_some()
            && preview.approve.as_ref().is_some_and(|sender| !sender.is_closed());
        let error = if !connected { Some(tr("voice.disconnected").to_owned()) }
            else if !self.voice.video_pending.contains(&Kind::Camera) && preview.approve.is_some() {
                Some(self.voice.video_error.clone().unwrap_or_else(|| tr("voice.camera_unavailable").into()))
            } else { None };
        let colors = Theme::global(cx).colors;
        div().size_full().flex().flex_col().gap_3()
            .child(div().relative().flex_1().min_h(px(0.)).overflow_hidden()
                .child(div().absolute().inset_0().child(preview.feed.clone()))
                .when(!ready && error.is_none(), |area| area.child(div().absolute().inset_0().flex()
                    .items_center().justify_center().child(tr("common.loading")))))
            .child(div().text_sm().text_color(if error.is_some() { colors.danger } else { colors.muted_foreground })
                .child(error.unwrap_or_else(|| tr("voice.preview_private").into())))
            .child(div().flex().flex_wrap().justify_end().gap_2().flex_shrink_0()
                .child(controls::labelled_action("camera-cancel", tr("common.cancel"))
                    .on_click(cx.listener(|view, _, window, cx| view.close_modal(window, cx))))
                .child(controls::labelled_action("camera-confirm", tr("voice.camera")).primary().disabled(!ready)
                    .on_click(cx.listener(|view, _, window, cx| {
                        let Some(modal) = view.modal.as_mut() else { return };
                        if modal.is_closing() { return; }
                        let ModalContent::CameraPreview(preview) = &mut modal.content else { return };
                        if preview.generation != view.voice.generation || view.voice.phase != Phase::Connected
                            || preview.feed.read(cx).image.is_none() { return; }
                        if let Some(approve) = preview.approve.take() { let _ = approve.send(()); }
                        view.close_modal(window, cx);
                    }))))
    }

    pub(super) fn attach_voice_feed(
        &mut self,
        id: String,
        info: FeedInfo,
        mut frames: watch::Receiver<Option<Arc<RenderImage>>>,
        cx: &mut Context<Self>,
    ) {
        self.voice.video_readers.remove(&id);
        self.remove_voice_feed(&id, cx);
        let feed = cx.new(|cx: &mut Context<Feed>| {
            cx.on_release(|feed, cx| {
                if let Some(image) = feed.image.take() {
                    cx.drop_image(image, None);
                }
            }).detach();
            Feed { info, image: frames.borrow_and_update().clone() }
        });
        let weak = feed.downgrade();
        let feed_id = feed.entity_id();
        let generation = self.voice.generation;
        self.voice.video_feeds.insert(id.clone(), feed);
        let stream_id = id.clone();
        let task = cx.spawn(async move |entity, cx| {
            while frames.changed().await.is_ok() {
                let image = frames.borrow_and_update().clone();
                if weak
                    .update(cx, |feed, cx| {
                        if let Some(previous) = std::mem::replace(&mut feed.image, image) {
                            cx.drop_image(previous, None);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
            let _ = entity.update(cx, |view, cx| {
                // A late EOF must not remove a replacement feed or a new room's feed.
                if view.voice.generation == generation && view.voice.video_feeds.get(&stream_id)
                    .is_some_and(|feed| feed.entity_id() == feed_id) {
                    view.remove_voice_feed(&stream_id, cx);
                    cx.notify();
                }
            });
        });
        self.voice.video_readers.insert(id, task);
    }

    pub(super) fn remove_voice_feed(&mut self, stream: &str, cx: &mut Context<Self>) {
        if let Some(feed) = self.voice.video_feeds.remove(stream) {
            self.voice.pins.remove(&super::stage::Pin::Screen(stream.to_owned()));
            if self.voice.mini.stream.as_deref() == Some(stream) {
                self.voice.mini = Default::default();
            }
            if let Some(image) = feed.update(cx, |feed, _| feed.image.take()) {
                cx.drop_image(image, None);
            }
        }
    }

    fn request_video(&mut self, kind: Kind, target: Option<ScreenTarget>, cx: &mut Context<Self>) -> bool {
        if self.voice.phase != Phase::Connected || self.voice.video_pending.contains(&kind) {
            return false;
        }
        let active = self.voice.video_active.contains(&kind);
        if !active && (kind == Kind::Camera || target.is_none()) {
            return false;
        }
        let command = if active { Command::StopVideo(kind) } else { Command::StartVideo(kind, target, None) };
        if self.voice.commands.as_ref().is_some_and(|commands| commands.send(command).is_ok()) {
            self.voice.video_pending.insert(kind);
            self.voice.video_error = None;
            cx.notify();
            true
        } else {
            false
        }
    }

    fn open_screen_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.phase != Phase::Connected
            || self.voice.video_pending.contains(&Kind::Screen)
            || self.voice.video_active.contains(&Kind::Screen) { return; }
        let system = system_picker();
        let generation = self.voice.generation;
        self.open_modal(ModalContent::ScreenPicker(ScreenPicker {
            generation,
            system,
            system_error: None,
            category: SourceKind::Screen,
            sources: None,
            selected: None,
            quality: ScreenQuality::default(),
            audio_sources: None,
            audio_selected: None,
            audio_loading: false,
            audio_error: None,
        }), window, cx);
        // On Wayland, quality must be selected BEFORE the system chooser
        // starts capture; don't launch the portal automatically.
        if !system {
            self.refresh_screen_picker(window, cx);
        }
    }

    fn start_system_screen_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_ref() else { return; };
        let ModalContent::ScreenPicker(picker) = &modal.content else { return; };
        if !picker.system || modal.is_closing() || picker.generation != self.voice.generation
            || self.voice.video_active.contains(&Kind::Screen)
            || self.voice.video_pending.contains(&Kind::Screen) { return; }
        let sequence = modal.sequence;
        let generation = picker.generation;
        let quality = picker.quality;
        if picker.audio_loading { return; }
        let audio = picker.audio_selected.clone();
        if !self.request_video(Kind::Screen, Some(ScreenTarget::SystemPicker(quality, audio)), cx) {
            self.update_system_screen_picker_error(Some(tr("voice.screen_picker.portal_unavailable").into()));
            cx.notify();
            return;
        }
        self.update_system_screen_picker_error(None);
        // Keep the modal visible until a frame is received and LiveKit has
        // published the selected stream. Failure stays visible for retry.
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            loop {
                executor.timer(Duration::from_millis(100)).await;
                let waiting = view.update_in(cx, |view, window, cx| {
                    if view.voice.generation != generation
                        || !view.modal.as_ref().is_some_and(|modal| modal.sequence == sequence && !modal.is_closing()) {
                        return false;
                    }
                    if view.voice.video_active.contains(&Kind::Screen) {
                        view.close_modal(window, cx);
                        return false;
                    }
                    view.voice.video_pending.contains(&Kind::Screen)
                });
                if !matches!(waiting, Ok(true)) { break; }
            }
        }).detach();
    }

    pub(super) fn update_system_screen_picker_error(&mut self, error: Option<String>) {
        let Some(modal) = self.modal.as_mut() else { return; };
        let ModalContent::ScreenPicker(picker) = &mut modal.content else { return; };
        if picker.system && picker.generation == self.voice.generation {
            picker.system_error = error;
        }
    }

    pub(in crate::workspace) fn cancel_system_screen_picker(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_ref() else { return; };
        let ModalContent::ScreenPicker(picker) = &modal.content else { return; };
        if picker.system && picker.generation == self.voice.generation
            && !self.voice.video_active.contains(&Kind::Screen)
            && self.voice.video_pending.contains(&Kind::Screen) {
            if let Some(commands) = &self.voice.commands {
                let _ = commands.send(Command::StopVideo(Kind::Screen));
            }
            // Keep pending until the worker acknowledges cancellation.
            cx.notify();
        }
    }

    fn refresh_screen_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_mut() else { return; };
        if modal.is_closing() || self.voice.phase != Phase::Connected { return; }
        let sequence = modal.sequence;
        let ModalContent::ScreenPicker(picker) = &mut modal.content else { return; };
        let generation = picker.generation;
        if picker.system || self.voice.generation != generation { return; }
        picker.sources = None;
        picker.selected = None;
        cx.notify();
        let job = self.runtime.spawn_blocking(list_screen_sources);
        cx.spawn_in(window, async move |view, cx| {
            let sources = job.await.unwrap_or_default();
            let _ = view.update_in(cx, |view, _, cx| {
                if view.voice.generation != generation { return; }
                let Some(modal) = view.modal.as_mut() else { return; };
                if modal.sequence != sequence || modal.is_closing() { return; }
                let ModalContent::ScreenPicker(picker) = &mut modal.content else { return; };
                picker.sources = Some(sources);
                cx.notify();
            });
        }).detach();
    }

    fn confirm_screen_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.modal.as_ref() else { return; };
        if modal.is_closing() { return; }
        let ModalContent::ScreenPicker(picker) = &modal.content else { return; };
        if picker.system || picker.generation != self.voice.generation || self.voice.video_active.contains(&Kind::Screen) { return; }
        let Some(source) = picker.selected.clone() else { return; };
        if !picker.sources.as_ref().is_some_and(|sources| sources.contains(&source)) { return; }
        let quality = picker.quality;
        if picker.audio_loading { return; }
        let audio = picker.audio_selected.clone();
        if self.request_video(Kind::Screen, Some(ScreenTarget::Explicit(source, quality, audio)), cx) {
            self.close_modal(window, cx);
        }
    }

    fn refresh_screen_audio(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(any(target_os = "linux", target_os = "windows")) || self.voice.phase != Phase::Connected
            || self.voice.video_pending.contains(&Kind::Screen) || self.voice.video_active.contains(&Kind::Screen) { return; }
        let Some(modal) = self.modal.as_mut() else { return; };
        if modal.is_closing() { return; }
        let sequence = modal.sequence;
        let ModalContent::ScreenPicker(picker) = &mut modal.content else { return; };
        let generation = picker.generation;
        if generation != self.voice.generation || picker.audio_loading { return; }
        picker.audio_loading = true;
        picker.audio_error = None;
        // Refresh never silently keeps or substitutes an audio target.
        picker.audio_selected = None;
        picker.audio_sources = None;
        cx.notify();
        let job = self.runtime.spawn(screen_audio::list());
        cx.spawn_in(window, async move |view, cx| {
            let result = job.await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string()));
            let _ = view.update_in(cx, |view, _, cx| {
                if view.voice.generation != generation { return; }
                let Some(modal) = view.modal.as_mut() else { return; };
                if modal.sequence != sequence || modal.is_closing() { return; }
                let ModalContent::ScreenPicker(picker) = &mut modal.content else { return; };
                picker.audio_loading = false;
                match result {
                    Ok(sources) => picker.audio_sources = Some(sources),
                    Err(error) => picker.audio_error = Some(error),
                }
                cx.notify();
            });
        }).detach();
    }

    fn screen_audio_control(&self, picker: &ScreenPicker, enabled: bool, cx: &mut Context<Self>) -> gpui::Div {
        let colors = Theme::global(cx).colors;
        let sequence = self.modal.as_ref().map(|modal| modal.sequence);
        let selected = picker.audio_selected.as_ref();
        let sources = picker.audio_sources.as_deref().unwrap_or(&[]);
        let hint = if picker.audio_loading { tr("common.loading").to_owned() }
            else if let Some(error) = &picker.audio_error { error.clone() }
            else if picker.audio_sources.is_some() && sources.is_empty() { tr("voice.screen_audio.empty").to_owned() }
            else { tr(if cfg!(target_os = "windows") { "voice.screen_audio.windows_hint" } else { "voice.screen_audio.hint" }).to_owned() };
        div().flex_shrink_0().flex().flex_col().gap_1()
            .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.screen_audio.title")))
            .child(div().flex().flex_wrap().gap_2().items_center()
                .child(controls::labelled_action("screen-audio-off", tr("voice.screen_audio.off"))
                    .ghost().selected(selected.is_none()).disabled(!enabled || picker.audio_loading)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.voice.video_pending.contains(&Kind::Screen) || view.voice.video_active.contains(&Kind::Screen) { return; }
                        if let Some(modal) = view.modal.as_mut() {
                            if modal.is_closing() || Some(modal.sequence) != sequence { return; }
                            if let ModalContent::ScreenPicker(picker) = &mut modal.content {
                                if picker.generation != view.voice.generation { return; }
                                picker.audio_selected = None;
                                cx.notify();
                            }
                        }
                    })))
                .child(controls::labelled_action("screen-audio-refresh", tr("voice.screen_audio.choose"))
                    .disabled(!enabled || picker.audio_loading)
                    .on_click(cx.listener(|view, _, window, cx| view.refresh_screen_audio(window, cx)))))
            .child(div().text_xs().text_color(colors.muted_foreground).child(hint))
            .when(!sources.is_empty(), |body| body.child(div().id("screen-audio-sources").max_h(px(100.)).min_w(px(0.))
                .overflow_y_scroll().overflow_x_hidden().flex().flex_col().gap_1()
                .children(sources.iter().enumerate().map(|(index, source)| {
                    let chosen = selected == Some(source);
                    let source = source.clone();
                    controls::row_button(("screen-audio-source", index)).w_full().selected(chosen).disabled(!enabled || picker.audio_loading)
                        .child(div().flex_1().min_w(px(0.)).truncate().child(source.label().to_owned()))
                        .tooltip(source.label().to_owned())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if view.voice.video_pending.contains(&Kind::Screen) || view.voice.video_active.contains(&Kind::Screen) { return; }
                            if let Some(modal) = view.modal.as_mut() {
                                if modal.is_closing() || Some(modal.sequence) != sequence { return; }
                                if let ModalContent::ScreenPicker(picker) = &mut modal.content {
                                    if picker.generation == view.voice.generation && !picker.audio_loading
                                        && picker.audio_sources.as_ref().is_some_and(|sources| sources.contains(&source)) {
                                        picker.audio_selected = Some(source.clone());
                                        cx.notify();
                                    }
                                }
                            }
                        }))
                }))))
    }

    fn screen_quality_control(&self, picker: &ScreenPicker, enabled: bool, cx: &mut Context<Self>) -> gpui::Div {
        let colors = Theme::global(cx).colors;
        let sequence = self.modal.as_ref().map(|modal| modal.sequence);
        let selected = picker.quality;
        div().flex_shrink_0().flex().flex_col().gap_1()
            .child(div().text_sm().text_color(colors.muted_foreground).child(tr("voice.screen_picker.quality")))
            .child(div().flex().flex_wrap().items_center().gap_2()
                .children(ScreenQuality::ALL.into_iter().enumerate().map(|(index, quality)| {
                    controls::labelled_action(("screen-picker-quality", index), quality.label())
                        .ghost().selected(selected == quality).disabled(!enabled)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if view.voice.phase != Phase::Connected
                                || view.voice.video_pending.contains(&Kind::Screen)
                                || view.voice.video_active.contains(&Kind::Screen) { return; }
                            if let Some(modal) = view.modal.as_mut() {
                                if modal.is_closing() || Some(modal.sequence) != sequence { return; }
                                if let ModalContent::ScreenPicker(picker) = &mut modal.content {
                                    if picker.generation != view.voice.generation { return; }
                                    picker.quality = quality;
                                    cx.notify();
                                }
                            }
                        }))
                })))
    }

    pub(in crate::workspace) fn screen_picker_body(&self, picker: &ScreenPicker, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let connected = self.voice.phase == Phase::Connected && picker.generation == self.voice.generation;
        if picker.system {
            let pending = self.voice.video_pending.contains(&Kind::Screen);
            let active = self.voice.video_active.contains(&Kind::Screen);
            let status = if !connected {
                tr("voice.screen_picker.disconnected").to_string()
            } else if active {
                tr("voice.screen_picker.started").to_string()
            } else if pending {
                tr("voice.screen_picker.portal_waiting").to_string()
            } else {
                picker.system_error.clone().unwrap_or_else(|| tr("voice.screen_picker.quality_system_hint").to_string())
            };
            return div().id("screen-picker-scroll").size_full().min_h(px(0.)).min_w(px(0.)).overflow_y_scroll().overflow_x_hidden().flex().flex_col().gap_3()
                .child(div().flex_grow().flex_shrink_0().text_sm().child(status))
                .child(self.screen_quality_control(picker, connected && !pending && !active, cx))
                .when(cfg!(any(target_os = "linux", target_os = "windows")), |body| body.child(self.screen_audio_control(picker, connected && !pending && !active, cx)))
                .child(div().flex().flex_wrap().justify_end().items_center().gap_2().flex_shrink_0()
                    .child(controls::labelled_action("screen-picker-system-close", tr(if active { "common.close" } else { "common.cancel" }))
                        .on_click(cx.listener(|view, _, window, cx| view.close_modal(window, cx))))
                    .child(controls::labelled_action("screen-picker-system-retry", tr(if picker.system_error.is_some() { "common.retry" } else { "voice.screen_picker.choose_system_source" }))
                        .primary().disabled(!connected || pending || active || picker.audio_loading)
                        .on_click(cx.listener(|view, _, window, cx| view.start_system_screen_picker(window, cx)))));
        }
        let ready = picker.sources.is_some();
        let selected = picker.selected.as_ref();
        let sources = picker.sources.as_deref().unwrap_or(&[]);
        let category = picker.category;
        let category_has_sources = sources.iter().any(|source| source.kind == category);
        let sequence = self.modal.as_ref().map(|modal| modal.sequence);
        div().id("screen-picker-scroll").size_full().min_h(px(0.)).min_w(px(0.)).overflow_y_scroll().overflow_x_hidden().flex().flex_col().gap_3()
            .child(div().flex_shrink_0().text_sm().text_color(colors.muted_foreground).child(tr("voice.screen_picker.hint")))
            .child(div().flex().flex_wrap().items_center().gap_2().flex_shrink_0()
                .child(div().flex().gap_1().children([
                    (tr("voice.screen_picker.screens"), SourceKind::Screen),
                    (tr("voice.screen_picker.windows"), SourceKind::Window),
                ].into_iter().enumerate().map(|(index, (label, tab))| {
                    controls::labelled_action(("screen-picker-tab", index), label)
                        .ghost().selected(category == tab).disabled(!ready)
                        .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(modal) = view.modal.as_mut() {
                            if modal.is_closing() || Some(modal.sequence) != sequence { return; }
                            if let ModalContent::ScreenPicker(picker) = &mut modal.content {
                                picker.category = tab;
                                picker.selected = None;
                                cx.notify();
                            }
                        }
                    }))
                })))
                .child(controls::labelled_action("screen-picker-refresh", tr("common.refresh"))
                    .disabled(!connected || !ready)
                    .on_click(cx.listener(|view, _, window, cx| view.refresh_screen_picker(window, cx)))))
            .child(div().id("screen-picker-sources").flex_1().min_h(px(112.)).min_w(px(0.))
                .overflow_y_scroll().overflow_x_hidden().flex().flex_col().gap_1()
                .when(!connected || !ready || !category_has_sources, |list| {
                    list.child(div().p_3().text_sm().text_color(colors.muted_foreground).child(
                        if !connected { tr("voice.screen_picker.disconnected") }
                        else if !ready { tr("common.loading") }
                        else { tr("voice.screen_picker.empty") }
                    ))
                })
                .when(connected && ready, |list| {
                    list.children(sources.iter().filter(|source| source.kind == category).enumerate().map(|(index, source)| {
                        let chosen = selected == Some(source);
                        let source = source.clone();
                        controls::row_button(("screen-picker-source", index))
                            .w_full().selected(chosen)
                            .child(div().flex_1().min_w(px(0.)).truncate().child(source.name()))
                            .tooltip(source.name())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(modal) = view.modal.as_mut() {
                                    if modal.is_closing() || Some(modal.sequence) != sequence { return; }
                                    if let ModalContent::ScreenPicker(picker) = &mut modal.content {
                                        if picker.category == source.kind && picker.sources.as_ref().is_some_and(|sources| sources.contains(&source)) {
                                            picker.selected = Some(source.clone());
                                            cx.notify();
                                        }
                                    }
                                }
                            }))
                    }))
                }))
            .child(self.screen_quality_control(picker, connected && !self.voice.video_pending.contains(&Kind::Screen), cx))
            .when(cfg!(any(target_os = "linux", target_os = "windows")), |body| body.child(self.screen_audio_control(picker, connected && !self.voice.video_pending.contains(&Kind::Screen) && !self.voice.video_active.contains(&Kind::Screen), cx)))
            .child(div().flex().flex_wrap().justify_end().items_center().gap_2().flex_shrink_0()
                .child(controls::labelled_action("screen-picker-cancel", tr("common.cancel"))
                    .on_click(cx.listener(|view, _, window, cx| view.close_modal(window, cx))))
                .child(controls::labelled_action("screen-picker-start", tr("voice.screen_picker.start"))
                    .primary()
                    .disabled(!connected || selected.is_none() || picker.audio_loading || self.voice.video_pending.contains(&Kind::Screen))
                    .on_click(cx.listener(|view, _, window, cx| view.confirm_screen_picker(window, cx)))))
    }

    pub(super) fn video_button(
        &self,
        kind: Kind,
        cx: &mut Context<Self>,
    ) -> crate::ui::controls::Button {
        let active = self.voice.video_active.contains(&kind);
        let label = if self.voice.video_pending.contains(&kind) {
            tr("common.loading")
        } else if active {
            match kind {
                Kind::Camera => tr("voice.camera_stop"),
                Kind::Screen => tr("voice.screen_stop"),
            }
        } else {
            kind.label()
        };
        controls::icon_action(
            match kind {
                Kind::Camera => "voice-camera",
                Kind::Screen => "voice-share-screen",
            },
            label,
            match kind {
                Kind::Camera => crate::server_icons::CAMERA,
                Kind::Screen => MONITOR,
            },
        )
        .size(px(30.))
        .p_0()
        .flex_shrink_0()
        .selected(active)
        .disabled(self.voice.phase != Phase::Connected || self.voice.video_pending.contains(&kind))
        .on_click(cx.listener(move |view, _, window, cx| {
            if view.voice.video_active.contains(&kind) {
                view.request_video(kind, None, cx);
            } else {
                match kind {
                    Kind::Screen => view.open_screen_picker(window, cx),
                    Kind::Camera => view.open_camera_preview(window, cx),
                }
            }
        }))
    }


    // Direct calls retain their compact video strip; voice channels use the
    // unified stage grid instead. Both consume the same feed entities.
    pub(in crate::workspace) fn voice_video_panel(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        if self.voice.video_feeds.is_empty() { return None; }
        let theme = Theme::global(cx);
        Some(div().flex().flex_wrap().gap_2().px_3().py_2()
            .children(self.voice.video_feeds.values().map(|feed| {
                let info = &feed.read(cx).info;
                let name = self.authors.get(&info.owner_id).or_else(|| self.voice.people.iter()
                    .find(|person| person.id == info.owner_id).map(|person| &person.name))
                    .unwrap_or(&info.name);
                div().flex_1().min_w(px(160.)).max_w_full()
                    .rounded(crate::appearance::themes::FrameTarget::VoiceTile.current(cx))
                    .overflow_hidden().bg(theme.colors.sidebar)
                    .child(div().w_full().h(px(230.)).child(feed.clone()))
                    .child(div().px_2().py_1().flex().items_center().gap_2().text_sm()
                        .child(div().min_w(px(0.)).truncate().child(name.clone()))
                        .when(info.kind == Kind::Screen, |row| row.child(live_badge(cx))))
            })).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_needs_a_preview_frame_and_explicit_approval() {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async {
            for (show_frame, approve, disconnect) in [
                (false, true, false), (true, false, false), (true, true, true), (true, true, false),
            ] {
                let (images, mut preview) = watch::channel(None);
                let (accept, approval) = tokio::sync::oneshot::channel();
                let (tx, mut frames) = mpsc::channel(2);
                let (_errors, mut errors) = mpsc::channel(1);
                let (shutdown, mut stop) = watch::channel(false);
                let task = tokio::spawn(async move {
                    wait_for_camera_approval(CameraGate { images, approval }, &mut frames, &mut errors, &mut stop).await
                });
                if show_frame {
                    tx.send(I420Buffer::new(16, 16)).await.unwrap();
                    tokio::time::timeout(Duration::from_secs(2), preview.changed()).await.unwrap().unwrap();
                    assert!(preview.borrow().is_some());
                    assert!(!task.is_finished());
                }
                if disconnect { shutdown.send(true).unwrap(); }
                if approve { accept.send(()).unwrap(); } else { drop(accept); }
                assert_eq!(task.await.unwrap().unwrap(), show_frame && approve && !disconnect);
            }
        });
    }

    #[test]
    fn preview_uses_bounded_bgra_without_changing_capture_dimensions() {
        let mut buffer = I420Buffer::new(1280, 720);
        let (y, u, v) = buffer.data_mut();
        y.fill(81); u.fill(90); v.fill(240); // red in BT.601 limited range
        let image = preview_image(&mut buffer, Kind::Camera).unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (960, 540));
        assert_eq!((buffer.width(), buffer.height()), (1280, 720));
        let pixel = &image.as_bytes(0).unwrap()[..4];
        assert!(pixel[2] > 200 && pixel[0] < 30 && pixel[3] == 255);
    }

    #[test]
    fn screen_quality_controls_resolution_and_encoder() {
        for (quality, dimensions, bitrate) in [
            (ScreenQuality::Hd, (1280, 720), 2_000_000),
            (ScreenQuality::FullHd, (1920, 1080), 4_000_000),
        ] {
            assert_eq!(quality.dimensions(), dimensions);
            let encoding = quality.encoding();
            assert_eq!(encoding.max_framerate, 30.0);
            assert_eq!(encoding.max_bitrate, bitrate);
            assert_eq!(fit_video(3840, 2160, dimensions.0, dimensions.1), dimensions);
            assert_eq!(fit_video(640, 480, dimensions.0, dimensions.1), (640, 480));
            assert_eq!(ScreenTarget::SystemPicker(quality, None).quality(), quality);
        }
        assert_eq!(ScreenQuality::default(), ScreenQuality::Hd);
    }

    #[test]
    fn screen_preview_preserves_full_hd() {
        let mut buffer = I420Buffer::new(1920, 1080);
        let (y, u, v) = buffer.data_mut();
        y.fill(16); u.fill(128); v.fill(128);
        let image = preview_image(&mut buffer, Kind::Screen).unwrap();
        assert_eq!((image.size(0).width.0, image.size(0).height.0), (1920, 1080));
    }

    #[test]
    fn capture_deadline_targets_30_fps_without_catch_up_bursts() {
        let start = Instant::now();
        assert_eq!(SCREEN_FRAME_INTERVAL.as_nanos(), 33_333_333);
        assert_eq!(next_capture_deadline(start, start + Duration::from_millis(2)), start + SCREEN_FRAME_INTERVAL);
        let delayed = start + Duration::from_millis(80);
        assert_eq!(next_capture_deadline(start, delayed), delayed + SCREEN_FRAME_INTERVAL);
    }

    #[test]
    fn selected_source_must_still_match() {
        let source = ScreenSource { kind: SourceKind::Window, id: 7, display_id: -1, title: "Editor".into(), number: 1 };
        assert!(source.matches(7, -1, "Editor"));
        assert!(!source.matches(8, -1, "Editor"));
        assert!(!source.matches(7, 0, "Editor"));
        assert!(!source.matches(7, -1, "Other window"));
    }

    #[test]
    fn video_fits_receiver_limits_with_even_chroma_dimensions() {
        assert_eq!(fit_video(1920, 1080, 1280, 720), (1280, 720));
        assert_eq!(fit_video(1080, 1920, 1280, 720), (404, 720));
        assert_eq!(fit_video(641, 481, 1280, 720), (640, 480));
        assert_eq!(fit_video(320, 240, 1280, 720), (320, 240));
    }
}
