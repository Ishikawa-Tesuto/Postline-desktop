use std::{
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use gpui::{Context, ObjectFit, Render, RenderImage, Window, div, img, prelude::*, px};
use gpui_component::{Disableable, Selectable, Theme};
use livekit::{
    options::TrackPublishOptions,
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
    io::AsyncReadExt,
    sync::{mpsc, watch},
};

use super::{Command, Event, Phase, Workspace};
use crate::{locale::tr, server_icons::MONITOR, workspace::controls};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Camera,
    Screen,
}

impl Kind {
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

pub(super) struct Feed {
    name: String,
    image: Option<Arc<RenderImage>>,
}

impl Render for Feed {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::global(cx);
        div()
            .flex_1()
            .min_w(px(160.))
            .max_w_full()
            .rounded(theme.radius)
            .overflow_hidden()
            .bg(theme.colors.sidebar)
            .children(self.image.as_ref().map(|image| {
                img(image.clone())
                    .w_full()
                    .h(px(230.))
                    .object_fit(ObjectFit::Contain)
            }))
            .child(div().px_2().py_1().text_sm().child(self.name.clone()))
    }
}

pub(super) struct Publishing {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Publishing {
    pub(super) fn stop(&self) {
        self.stop.send_replace(true);
    }
    pub(super) fn finished(&self) -> bool {
        self.task.is_finished()
    }
}

impl Drop for Publishing {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn publish(
    kind: Kind,
    participant: LocalParticipant,
    events: mpsc::UnboundedSender<Event>,
) -> Publishing {
    let (stop, mut shutdown) = watch::channel(false);
    let task = tokio::spawn(async move {
        let result = publish_until_stopped(kind, participant, &mut shutdown, &events).await;
        let _ = events.send(Event::VideoStatus(
            kind,
            false,
            result.err().map(|error| error.to_string()),
        ));
    });
    Publishing { stop, task }
}

async fn publish_until_stopped(
    kind: Kind,
    participant: LocalParticipant,
    stop: &mut watch::Receiver<bool>,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<()> {
    let (sender, mut frames) = mpsc::channel(2);
    let (errors, mut error) = mpsc::channel(1);
    match kind {
        Kind::Screen => {
            tokio::task::spawn_blocking(move || {
                if let Err(failure) = capture_screen(sender.clone()) {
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
    let initial = tokio::select! {
        _ = stop.changed() => return Ok(()),
        result = tokio::time::timeout(Duration::from_secs(30), frames.recv()) => {
            result.ok().flatten().ok_or_else(|| error.try_recv().unwrap_or_else(|_| anyhow::anyhow!(tr("voice.video_no_frames"))))?
        }
    };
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
                simulcast: false,
                ..Default::default()
            },
        )
        .await?;
    if !*stop.borrow() {
        let _ = events.send(Event::VideoStatus(kind, true, None));
    }
    let mut next = Some(initial);
    let result = loop {
        if *stop.borrow() {
            break Ok(());
        }
        if let Some(buffer) = next.take() {
            let frame = VideoFrame::new(VideoRotation::VideoRotation0, buffer);
            source.capture_frame(&frame);
        }
        tokio::select! {
            _ = stop.changed() => break Ok(()),
            frame = frames.recv() => match frame {
                Some(buffer) => next = Some(buffer),
                None => break Err(error.try_recv().unwrap_or_else(|_| anyhow::anyhow!(tr("voice.video_no_frames")))),
            }
        }
    };
    drop(frames);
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

fn screen_buffer(frame: &DesktopFrame) -> Option<I420Buffer> {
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
    let size = fit_video(width, height, 1280, 720);
    Some(if size == (width, height) {
        buffer
    } else {
        buffer.scale(size.0 as i32, size.1 as i32)
    })
}

fn capture_screen(sender: mpsc::Sender<I420Buffer>) -> Result<()> {
    #[cfg(target_os = "linux")]
    let system_picker = std::env::var_os("WAYLAND_DISPLAY").is_some();
    #[cfg(target_os = "macos")]
    let system_picker = true;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let system_picker = false;
    #[cfg(target_os = "linux")]
    let source_type = if system_picker {
        DesktopCaptureSourceType::Generic
    } else {
        DesktopCaptureSourceType::Screen
    };
    #[cfg(not(target_os = "linux"))]
    let source_type = DesktopCaptureSourceType::Screen;
    let mut options = DesktopCapturerOptions::new(source_type);
    options.set_include_cursor(true);
    let mut capturer = DesktopCapturer::new(options).context(tr("voice.screen_unavailable"))?;
    let display = if system_picker {
        None
    } else {
        Some(
            capturer
                .get_source_list()
                .into_iter()
                .next()
                .context(tr("voice.screen_unavailable"))?,
        )
    };
    let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let callback_failed = failed.clone();
    let frames = sender.clone();
    capturer.start_capture(display, move |result| match result {
        Ok(frame) => {
            if let Some(buffer) = screen_buffer(&frame) {
                let _ = frames.try_send(buffer);
            }
        }
        Err(CaptureError::Permanent) => {
            callback_failed.store(true, std::sync::atomic::Ordering::Relaxed)
        }
        Err(CaptureError::Temporary) => {}
    });
    while !sender.is_closed() {
        ensure!(
            !failed.load(std::sync::atomic::Ordering::Relaxed),
            "{}",
            tr("voice.screen_unavailable")
        );
        capturer.capture_frame();
        std::thread::sleep(Duration::from_millis(66));
    }
    Ok(())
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
               "-an", "-vf", "fps=15,scale=640:480:force_original_aspect_ratio=decrease,pad=640:480:(ow-iw)/2:(oh-ih)/2",
               "-pix_fmt", "yuv420p", "-f", "rawvideo", "pipe:1"])
        .stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn().context(tr("voice.camera_ffmpeg"))?;
    let mut video = process
        .stdout
        .take()
        .context(tr("voice.camera_unavailable"))?;
    let mut bytes = vec![0; 640 * 480 * 3 / 2];
    loop {
        tokio::select! {
            _ = sender.closed() => return Ok(()),
            result = video.read_exact(&mut bytes) => { result.context(tr("voice.camera_unavailable"))?; }
        }
        let mut frame = I420Buffer::new(640, 480);
        let (y, u, v) = frame.data_mut();
        let (input_y, uv) = bytes.split_at(640 * 480);
        let (input_u, input_v) = uv.split_at(320 * 240);
        let (sy, su, sv) = (y.len() / 480, u.len() / 240, v.len() / 240);
        for (destination, source, stride, width) in [
            (y, input_y, sy, 640),
            (u, input_u, su, 320),
            (v, input_v, sv, 320),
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

pub(super) fn receive(track: RemoteVideoTrack) -> watch::Receiver<Option<Arc<RenderImage>>> {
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
            if last.elapsed() < Duration::from_millis(66) {
                continue;
            }
            last = Instant::now();
            let (width, height) = (frame.buffer.width(), frame.buffer.height());
            if width < 2 || height < 2 || width > 8192 || height > 8192 {
                continue;
            }
            let mut buffer = frame.buffer.to_i420();
            let size = fit_video(width, height, 960, 540);
            let scaled = if size == (width, height) {
                buffer
            } else {
                buffer.scale(size.0 as i32, size.1 as i32)
            };
            let (width, height) = size;
            let mut pixels = vec![0; (width * height * 4) as usize];
            scaled.to_argb(
                VideoFormatType::ARGB,
                &mut pixels,
                width * 4,
                width as i32,
                height as i32,
            );
            if let Some(image) = image::RgbaImage::from_raw(width, height, pixels) {
                let _ = frames.send(Some(Arc::new(RenderImage::new(vec![image::Frame::new(
                    image,
                )]))));
            }
        }
    });
    receiver
}

impl Workspace {
    pub(super) fn attach_voice_feed(
        &mut self,
        id: String,
        name: String,
        mut frames: watch::Receiver<Option<Arc<RenderImage>>>,
        cx: &mut Context<Self>,
    ) {
        let feed = cx.new(|_| Feed {
            name,
            image: frames.borrow_and_update().clone(),
        });
        let weak = feed.downgrade();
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
                view.remove_voice_feed(&stream_id, cx);
                cx.notify();
            });
        });
        self.voice.video_readers.insert(id, task);
    }

    pub(super) fn remove_voice_feed(&mut self, stream: &str, cx: &mut Context<Self>) {
        if let Some(feed) = self.voice.video_feeds.remove(stream) {
            if let Some(image) = feed.update(cx, |feed, _| feed.image.take()) {
                cx.drop_image(image, None);
            }
        }
    }

    pub(super) fn video_button(
        &self,
        kind: Kind,
        cx: &mut Context<Self>,
    ) -> crate::ui::controls::Button {
        let active = self.voice.video_active.contains(&kind);
        let label = if active {
            tr("voice.video_stop")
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
        .on_click(cx.listener(move |view, _, _, cx| {
            if let Some(commands) = &view.voice.commands {
                if commands.send(Command::ToggleVideo(kind)).is_ok() {
                    view.voice.video_pending.insert(kind);
                    cx.notify();
                }
            }
        }))
    }

    pub(in crate::workspace) fn voice_video_panel(&self) -> Option<gpui::AnyElement> {
        if self.voice.video_feeds.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .px_3()
                .py_2()
                .children(self.voice.video_feeds.values().cloned())
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_fits_receiver_limits_with_even_chroma_dimensions() {
        assert_eq!(fit_video(1920, 1080, 1280, 720), (1280, 720));
        assert_eq!(fit_video(1080, 1920, 1280, 720), (404, 720));
        assert_eq!(fit_video(641, 481, 1280, 720), (640, 480));
        assert_eq!(fit_video(320, 240, 1280, 720), (320, 240));
    }
}
