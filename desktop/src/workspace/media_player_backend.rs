//! libmpv lives on one worker thread. GPUI sees only controls, state, and the latest frame.
use super::{
    media_player_format::{Format, Kind},
    media_scheduler::{cancelled, is_cancelled},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use gpui::RenderImage;
use libloading::Library;
use std::{
    collections::HashMap,
    ffi::{c_char, c_double, c_int, c_ulong, c_void, CStr, CString},
    future::Future,
    io::Read,
    ptr, slice,
    sync::{mpsc, Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::watch;

const STREAM: &CStr = c"postline://attachment";
const MIN_API_VERSION: c_ulong = (2 << 16) | 3;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_COMMAND_REPLY: c_int = 5;
const EVENT_END_FILE: c_int = 7;
const END_FILE_EOF: c_int = 0;
const EVENT_FILE_LOADED: c_int = 8;
const EVENT_PROPERTY_CHANGE: c_int = 22;
const FORMAT_FLAG: c_int = 3;
const FORMAT_INT64: c_int = 4;
const FORMAT_DOUBLE: c_int = 5;
const LOAD_FILE: u64 = 1;
const TRACK: u64 = 2;
const TIME: u64 = 3;
const DURATION: u64 = 4;
const ENDED: u64 = 5;
const PAUSED: u64 = 6;
const SEEKABLE: u64 = 7;
const MUTED: u64 = 8;
const DISPLAY_WIDTH: u64 = 9;
const DISPLAY_HEIGHT: u64 = 10;
const DISPLAY_ROTATION: u64 = 11;
const FRAME_READY: u64 = 1;
const DEFAULT_FRAME_SIZE: (usize, usize) = (768, 432);
const MAX_FRAME_EDGE: f64 = 768.;
const MAX_FRAME_PIXELS: f64 = (768 * 432) as f64;
const PREVIEW_CHUNK: usize = 128 * 1024;
const PREVIEW_CHUNKS: usize = 16;
const PREVIEW_DEADLINE: Duration = Duration::from_secs(7);

pub(super) enum Command {
    TogglePause,
    SeekPercent(f64),
    SeekRelative(f64),
    Volume(f64),
    ToggleMute,
    VideoVisible(bool),
    VideoExpanded(bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Phase {
    Loading,
    Ready,
    MissingLibrary,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Status {
    pub phase: Phase,
    pub paused: bool,
    pub ended: bool,
    pub seekable: bool,
    pub time: f64,
    pub duration: f64,
    pub muted: bool,
    // Source display geometry, not the rounded software render target.
    pub video_aspect: Option<f32>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            phase: Phase::Loading,
            paused: false,
            ended: false,
            seekable: false,
            time: 0.,
            duration: 0.,
            muted: false,
            video_aspect: None,
        }
    }
}

#[derive(Default)]
struct Latest {
    status: Status,
    frame: Option<Arc<RenderImage>>,
}

pub(super) struct Worker {
    commands: mpsc::Sender<Command>,
    latest: Arc<Mutex<Latest>>,
    updates: watch::Receiver<()>,
    #[cfg(test)]
    thread: std::thread::JoinHandle<()>,
}

impl Worker {
    pub fn start(
        format: Format,
        bytes: Arc<Vec<u8>>,
        video_visible: bool,
        video_expanded: bool,
    ) -> Result<Self> {
        let (commands, receiver) = mpsc::channel();
        let latest = Arc::new(Mutex::new(Latest::default()));
        let output = latest.clone();
        let (updated, updates) = watch::channel(());
        let thread = std::thread::Builder::new()
            .name("postline-media".into())
            .spawn(move || {
                let phase = if !format.matches_header(&bytes) {
                    Phase::Failed
                } else if let Ok(api) = Mpv::shared() {
                    match play(
                        api,
                        format,
                        MediaInput::Memory(bytes),
                        receiver,
                        &output,
                        Some(&updated),
                        video_visible,
                        video_expanded,
                    ) {
                        Ok(()) => return,
                        Err(error) => {
                            eprintln!("Postline media: {error:#}");
                            Phase::Failed
                        }
                    }
                } else {
                    Phase::MissingLibrary
                };
                output.lock().expect("media state lock").status.phase = phase;
                updated.send_replace(());
            })?;
        #[cfg(not(test))]
        drop(thread);
        Ok(Self {
            commands,
            latest,
            updates,
            #[cfg(test)]
            thread,
        })
    }

    pub(super) fn updates(&self) -> watch::Receiver<()> {
        self.updates.clone()
    }

    #[cfg(test)]
    fn join(self) {
        drop(self.commands);
        self.thread.join().unwrap();
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn snapshot(&self) -> (Status, Option<Arc<RenderImage>>) {
        let mut latest = self.latest.lock().expect("media state lock");
        (latest.status, latest.frame.take())
    }
}

pub(super) struct VideoPreview {
    pub poster: Arc<RenderImage>,
    pub aspect: f32,
}

pub(super) fn preview(
    api: postline_core::Api,
    session: postline_core::Session,
    runtime: tokio::runtime::Handle,
    source: String,
    format: Format,
    mut cancel: watch::Receiver<bool>,
) -> Option<VideoPreview> {
    if is_cancelled(&cancel) {
        return None;
    }
    let mpv = Mpv::shared().ok()?;
    let deadline = Instant::now() + PREVIEW_DEADLINE;
    let (head, length) = runtime.block_on(preview_chunk(
        &mut cancel,
        deadline,
        api.playable_attachment_chunk(&session, &source, 0, PREVIEW_CHUNK),
    ))?;
    if !format.matches_header(&head) {
        return None;
    }
    let input = MediaInput::Preview(Arc::new(PreviewInput {
        api,
        session,
        runtime,
        source,
        head,
        length,
        deadline,
        cancel,
        remaining: Mutex::new(PREVIEW_CHUNKS - 1),
    }));
    let (_commands, receiver) = mpsc::channel();
    let output = Mutex::new(Latest::default());
    play(mpv, format, input, receiver, &output, None, true, false).ok()?;
    let latest = output.into_inner().ok()?;
    Some(VideoPreview {
        poster: latest.frame?,
        aspect: latest.status.video_aspect?,
    })
}

/// Decode a local attachment without making a network request or opening an audio output.
pub(super) fn local_video_preview(bytes: Arc<Vec<u8>>, format: Format) -> Option<VideoPreview> {
    decode_local_video(bytes, format).ok()
}

pub(crate) fn check_media(path: &std::path::Path) -> Result<()> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("Could not open {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(postline_core::ATTACHMENT_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= postline_core::ATTACHMENT_LIMIT,
        "Video exceeds the attachment limit"
    );
    let format = Format::for_media(&postline_core::Media {
        original_name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        ..Default::default()
    })
    .context("Unsupported video format")?;
    decode_local_video(Arc::new(bytes), format)?;
    Ok(())
}

fn decode_local_video(bytes: Arc<Vec<u8>>, format: Format) -> Result<VideoPreview> {
    ensure!(format.kind == Kind::Video && format.matches_header(&bytes), "Invalid video header");
    let mpv = Mpv::shared()?;
    let (_commands, receiver) = mpsc::channel();
    let output = Mutex::new(Latest::default());
    let input = MediaInput::LocalPreview(bytes, Instant::now() + Duration::from_secs(2));
    play(mpv, format, input, receiver, &output, None, true, false)?;
    let latest = output.into_inner().expect("media state lock");
    Ok(VideoPreview {
        poster: latest.frame.context("No decoded video frame")?,
        aspect: latest.status.video_aspect.context("Unknown video aspect ratio")?,
    })
}

async fn preview_chunk<T>(
    cancel: &mut watch::Receiver<bool>,
    deadline: Instant,
    fetch: impl Future<Output = Result<T>>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = cancelled(cancel) => None,
        result = tokio::time::timeout_at(deadline.into(), fetch) => result.ok()?.ok(),
    }
}

#[derive(Clone)]
enum MediaInput {
    Memory(Arc<Vec<u8>>),
    LocalPreview(Arc<Vec<u8>>, Instant),
    Preview(Arc<PreviewInput>),
}

impl MediaInput {
    fn len(&self) -> usize {
        match self {
            Self::Memory(bytes) | Self::LocalPreview(bytes, _) => bytes.len(),
            Self::Preview(input) => input.length,
        }
    }

    fn preview_deadline(&self) -> Option<Instant> {
        match self {
            Self::Preview(input) => Some(input.deadline),
            Self::LocalPreview(_, deadline) => Some(*deadline),
            Self::Memory(_) => None,
        }
    }
}

struct PreviewInput {
    api: postline_core::Api,
    session: postline_core::Session,
    runtime: tokio::runtime::Handle,
    source: String,
    head: Vec<u8>,
    length: usize,
    deadline: Instant,
    cancel: watch::Receiver<bool>,
    remaining: Mutex<usize>,
}

impl PreviewInput {
    fn fetch(&self, offset: usize) -> Option<Vec<u8>> {
        if Instant::now() >= self.deadline || is_cancelled(&self.cancel) {
            return None;
        }
        {
            let mut remaining = self.remaining.lock().ok()?;
            *remaining = remaining.checked_sub(1)?;
        }
        let length = PREVIEW_CHUNK.min(self.length - offset);
        let mut cancel = self.cancel.clone();
        let (bytes, total) = self.runtime.block_on(preview_chunk(
            &mut cancel,
            self.deadline,
            self.api
                .playable_attachment_chunk(&self.session, &self.source, offset, length),
        ))?;
        (total == self.length).then_some(bytes)
    }
}

fn play(
    api: &Mpv,
    format: Format,
    input: MediaInput,
    receiver: mpsc::Receiver<Command>,
    output: &Mutex<Latest>,
    updated: Option<&watch::Sender<()>>,
    mut video_visible: bool,
    mut video_expanded: bool,
) -> Result<()> {
    let deadline = input.preview_deadline();
    let player = Player::new(api, format, input)?;
    let mut status = Status::default();
    let mut file_loaded = false;
    let mut track_present = false;
    let start = Instant::now();
    let mut pixels = Vec::new();
    let mut display_width = 0;
    let mut display_height = 0;
    let mut rotation = 0;
    let mut rendered_geometry = None;
    let mut frame_due = Instant::now();
    let mut frame_pending = false;
    let mut status_due = Instant::now();
    loop {
        if deadline.is_some_and(|deadline| Instant::now() >= deadline)
            || matches!(&*player.input, MediaInput::Preview(input) if is_cancelled(&input.cancel))
        {
            return Ok(());
        }
        let tick = if deadline.is_some()
            || (format.kind == Kind::Video && video_visible && !status.paused && !status.ended)
        {
            Duration::from_millis(8)
        } else {
            Duration::from_millis(25)
        };
        match receiver.recv_timeout(tick) {
            Ok(command) => {
                for command in std::iter::once(command).chain(receiver.try_iter()) {
                    if let Command::VideoVisible(visible) = command {
                        frame_pending |= visible && !video_visible;
                        video_visible = visible;
                    } else if let Command::VideoExpanded(expanded) = command {
                        video_expanded = expanded;
                    } else {
                        player.control(command, status);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        loop {
            // The event storage belongs to mpv and is replaced on the next wait.
            let event = unsafe { &*(api.wait_event)(player.handle, 0.) };
            match event.id {
                0 => break,
                EVENT_FILE_LOADED => file_loaded = true,
                EVENT_COMMAND_REPLY if event.userdata == LOAD_FILE => {
                    check(event.error, "loadfile")?;
                }
                EVENT_PROPERTY_CHANGE if !event.data.is_null() => {
                    let property = unsafe { &*event.data.cast::<EventProperty>() };
                    match event.userdata {
                        TRACK => track_present = property.int64().is_some_and(|id| id > 0),
                        TIME => status.time = property.number(),
                        DURATION => status.duration = property.number(),
                        ENDED => status.ended = property.flag(),
                        PAUSED => status.paused = property.flag(),
                        SEEKABLE => status.seekable = property.flag(),
                        MUTED => status.muted = property.flag(),
                        DISPLAY_WIDTH => display_width = property.int64().unwrap_or_default(),
                        DISPLAY_HEIGHT => display_height = property.int64().unwrap_or_default(),
                        DISPLAY_ROTATION => {
                            rotation = property.int64().unwrap_or_default().rem_euclid(360)
                        }
                        _ => {}
                    }
                }
                EVENT_END_FILE if !event.data.is_null() => {
                    let end = unsafe { &*event.data.cast::<EndFile>() };
                    if end.reason == END_FILE_EOF && end.error >= 0 {
                        status.ended = true;
                        continue;
                    }
                    bail!(
                        "media ended unexpectedly (reason {}, error {})",
                        end.reason,
                        end.error
                    );
                }
                EVENT_SHUTDOWN => bail!("media engine stopped"),
                _ => {}
            }
        }
        if status.phase == Phase::Loading {
            if file_loaded && track_present {
                status.phase = Phase::Ready;
            } else if start.elapsed() > Duration::from_secs(10) {
                bail!("media load timed out");
            }
        }
        let mut frame = None;
        if !player.render.is_null() && Instant::now() >= frame_due {
            // Fit the source's display aspect before sending the frame to GPUI.
            let update = unsafe { (api.render_update)(player.render) };
            frame_pending |= update & FRAME_READY != 0;
            if !video_visible && frame_pending {
                player.skip_frame()?;
                frame_pending = false;
            }
            // Do not publish a guessed 16:9 frame while mpv is still discovering
            // display dimensions. Keep polling commands and status in the meantime.
            if let Some(aspect) = display_aspect(display_width, display_height, rotation) {
                let size = render_frame_size(display_width, display_height);
                let size = match (deadline.is_some(), video_expanded) {
                    (true, _) => limit_frame_edge(size, 400),
                    (false, false) => limit_frame_edge(size, 480),
                    (false, true) => size,
                };
                let geometry = (size, rotation);
                // Display properties can arrive after the first frame, including while paused.
                if video_visible
                    && (frame_pending || rendered_geometry.is_some_and(|previous| previous != geometry))
                {
                    frame = Some(player.frame(&mut pixels, size, rotation)?);
                    status.video_aspect = Some(aspect);
                    frame_pending = false;
                    rendered_geometry = Some(geometry);
                    frame_due = Instant::now() + Duration::from_millis(30);
                }
            }
        }
        let mut latest = output.lock().expect("media state lock");
        if frame.is_some()
            || latest.status.phase != status.phase
            || (latest.status != status && Instant::now() >= status_due)
        {
            latest.status = status;
            let has_frame = frame.is_some();
            if has_frame {
                latest.frame = frame;
            }
            drop(latest);
            status_due = Instant::now() + Duration::from_millis(100);
            if let Some(updated) = updated {
                updated.send_replace(());
            }
            if has_frame && deadline.is_some() {
                return Ok(());
            }
        }
    }
}

fn display_aspect(width: i64, height: i64, rotation: i64) -> Option<f32> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let (width, height) = if matches!(rotation.rem_euclid(360), 90 | 270) {
        (height, width)
    } else {
        (width, height)
    };
    Some(width as f32 / height as f32)
}

fn limit_frame_edge((width, height): (usize, usize), edge: usize) -> (usize, usize) {
    let longest = width.max(height).max(edge);
    (
        (width * edge / longest).max(1),
        (height * edge / longest).max(1),
    )
}

fn render_frame_size(width: i64, height: i64) -> (usize, usize) {
    if width <= 0 || height <= 0 {
        return DEFAULT_FRAME_SIZE;
    }
    let (width, height) = (width as f64, height as f64);
    let scale = (MAX_FRAME_EDGE / width.max(height))
        .min((MAX_FRAME_PIXELS / (width * height)).sqrt())
        .min(1.);
    (
        (width * scale).floor().max(1.) as usize,
        (height * scale).floor().max(1.) as usize,
    )
}

struct Player<'a> {
    api: &'a Mpv,
    handle: *mut c_void,
    render: *mut c_void,
    // The registered protocol may open a reader on mpv's demux thread. Its
    // context must stay at a stable address until terminate_destroy returns.
    input: Box<MediaInput>,
}

impl<'a> Player<'a> {
    fn new(api: &'a Mpv, format: Format, input: MediaInput) -> Result<Self> {
        let preview = input.preview_deadline().is_some();
        let handle = unsafe { (api.create)() };
        ensure!(!handle.is_null(), "could not create libmpv instance");
        let mut player = Self {
            api,
            handle,
            render: ptr::null_mut(),
            input: Box::new(input),
        };
        for (key, value) in [
            (c"config", c"no"),
            (c"idle", c"yes"),
            (c"keep-open", c"yes"),
            (c"load-scripts", c"no"),
            (c"autoload-files", c"no"),
            (c"access-references", c"no"),
            (c"ytdl", c"no"),
            (c"osc", c"no"),
            (c"osd-level", c"0"),
            (c"sid", c"no"),
            (c"audio-display", c"no"),
            (c"volume", c"70"),
            (c"demuxer", c"+lavf"),
            (c"demuxer-lavf-format", format.demuxer),
            // mpv supplies the main AVIO stream via our read callback. Lavf must
            // have no file or network protocol for opening secondary streams.
            (c"demuxer-lavf-o", c"protocol_whitelist=postline"),
            (c"vd-lavc-threads", c"2"),
        ] {
            player.option(key, value)?;
        }
        if preview {
            player.option(c"pause", c"yes")?;
            player.option(c"aid", c"no")?;
            player.option(c"cache", c"no")?;
            player.option(c"demuxer-readahead-secs", c"0")?;
        }
        // Use mpv's timed null output in tests to exercise the audio clock
        // without relying on the machine's speakers or audio server.
        #[cfg(test)]
        player.option(c"ao", c"null")?;
        match format.kind {
            Kind::Audio => player.option(c"vid", c"no")?,
            Kind::Video => {
                player.option(c"vo", c"libmpv")?;
                // libmpv's software renderer can crop against the unrotated
                // frame using rotated bounds. Rotate the rendered pixels instead.
                player.option(c"video-rotate", c"no")?;
            }
        }
        check(unsafe { (api.init)(handle) }, "mpv_initialize")?;
        check(
            unsafe {
                (api.add_stream)(
                    handle,
                    c"postline".as_ptr(),
                    ptr::from_mut(player.input.as_mut()).cast(),
                    open_stream,
                )
            },
            "mpv_stream_cb_add_ro",
        )?;
        if format.kind == Kind::Video {
            let mut params = [
                RenderParam::new(1, c"sw".as_ptr().cast()),
                RenderParam::end(),
            ];
            check(
                unsafe { (api.render_create)(&mut player.render, handle, params.as_mut_ptr()) },
                "mpv_render_context_create",
            )?;
        }
        let track = match format.kind {
            Kind::Video => c"current-tracks/video/id",
            Kind::Audio => c"current-tracks/audio/id",
        };
        for (id, key, property_format) in [
            (TRACK, track, FORMAT_INT64),
            (TIME, c"time-pos", FORMAT_DOUBLE),
            (DURATION, c"duration", FORMAT_DOUBLE),
            (ENDED, c"eof-reached", FORMAT_FLAG),
            (PAUSED, c"pause", FORMAT_FLAG),
            (SEEKABLE, c"seekable", FORMAT_FLAG),
            (MUTED, c"mute", FORMAT_FLAG),
            (DISPLAY_WIDTH, c"dwidth", FORMAT_INT64),
            (DISPLAY_HEIGHT, c"dheight", FORMAT_INT64),
            (DISPLAY_ROTATION, c"video-dec-params/rotate", FORMAT_INT64),
        ] {
            check(
                unsafe { (api.observe)(handle, id, key.as_ptr(), property_format) },
                "mpv_observe_property",
            )?;
        }
        player.command(LOAD_FILE, &[c"loadfile", STREAM])?;
        Ok(player)
    }

    fn option(&self, key: &CStr, value: &CStr) -> Result<()> {
        check(
            unsafe { (self.api.set_option)(self.handle, key.as_ptr(), value.as_ptr()) },
            &key.to_string_lossy(),
        )
    }

    // Commands and property updates are asynchronous so the mpv core never
    // waits on this thread while it is needed to render a frame.
    fn command(&self, request: u64, words: &[&CStr]) -> Result<()> {
        let mut args: Vec<*const c_char> = words.iter().map(|word| word.as_ptr()).collect();
        args.push(ptr::null());
        check(
            unsafe { (self.api.command)(self.handle, request, args.as_ptr()) },
            "mpv_command_async",
        )
    }

    fn seek(&self, seconds_or_percent: f64, mode: &CStr) {
        if let Ok(value) = CString::new(format!("{seconds_or_percent:.3}")) {
            let _ = self.command(0, &[c"seek", &value, mode]);
        }
    }

    fn control(&self, command: Command, status: Status) {
        if status.phase != Phase::Ready {
            return;
        }
        match command {
            Command::VideoVisible(_) | Command::VideoExpanded(_) => {}
            Command::TogglePause if status.ended => {
                self.seek(0., c"absolute");
                let _ = self.command(0, &[c"set", c"pause", c"no"]);
            }
            Command::TogglePause => {
                let _ = self.command(0, &[c"cycle", c"pause"]);
            }
            Command::SeekPercent(percent) if status.seekable => {
                self.seek(percent, c"absolute-percent+exact");
            }
            Command::SeekRelative(seconds) if status.seekable => {
                self.seek(seconds, c"relative+exact");
            }
            Command::Volume(volume) => {
                if let Ok(value) = CString::new(format!("{volume:.0}")) {
                    let _ = self.command(0, &[c"set", c"volume", &value]);
                }
            }
            Command::ToggleMute => {
                let _ = self.command(0, &[c"cycle", c"mute"]);
            }
            _ => {}
        }
    }

    fn skip_frame(&self) -> Result<()> {
        // Keep mpv's video clock moving without allocating or drawing pixels.
        let skip = 1 as c_int;
        let wait = 0 as c_int;
        let mut params = [
            RenderParam::new(12, ptr::from_ref(&wait).cast()),
            RenderParam::new(13, ptr::from_ref(&skip).cast()),
            RenderParam::end(),
        ];
        check(
            unsafe { (self.api.render_frame)(self.render, params.as_mut_ptr()) },
            "mpv_render_context_render (skip)",
        )
    }

    fn frame(
        &self,
        pixels: &mut Vec<u32>,
        (width, height): (usize, usize),
        rotation: i64,
    ) -> Result<Arc<RenderImage>> {
        pixels.resize(width * height, 0);
        let size = [width as c_int, height as c_int];
        let stride = width * 4;
        let wait = 0 as c_int;
        let mut params = [
            RenderParam::new(12, ptr::from_ref(&wait).cast()),
            RenderParam::new(17, size.as_ptr().cast()),
            RenderParam::new(18, c"bgr0".as_ptr().cast()),
            RenderParam::new(19, ptr::from_ref(&stride).cast()),
            RenderParam::new(20, pixels.as_mut_ptr().cast()),
            RenderParam::end(),
        ];
        check(
            unsafe { (self.api.render_frame)(self.render, params.as_mut_ptr()) },
            "mpv_render_context_render",
        )?;
        // libmpv writes BGRX with unspecified alpha. GPUI expects opaque BGRA.
        let alpha = u32::from_ne_bytes([0, 0, 0, 255]);
        for pixel in pixels.iter_mut() {
            *pixel |= alpha;
        }
        // Every u32 is initialized and the byte view stays within the allocation.
        let bytes =
            unsafe { slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), pixels.len() * 4) }
                .to_vec();
        let frame = image::RgbaImage::from_raw(width as u32, height as u32, bytes)
            .ok_or_else(|| anyhow!("invalid media frame size"))?;
        let frame = match rotation {
            90 => image::imageops::rotate90(&frame),
            180 => image::imageops::rotate180(&frame),
            270 => image::imageops::rotate270(&frame),
            _ => frame,
        };
        Ok(Arc::new(RenderImage::new(vec![image::Frame::new(frame)])))
    }
}

impl Drop for Player<'_> {
    fn drop(&mut self) {
        // Free the render context and retire stream callbacks before dropping input.
        unsafe {
            if !self.render.is_null() {
                (self.api.render_free)(self.render);
            }
            (self.api.destroy)(self.handle);
        }
    }
}

struct StreamReader {
    input: MediaInput,
    chunks: HashMap<usize, Vec<u8>>,
    offset: usize,
}

#[repr(C)]
struct StreamInfo {
    cookie: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, *mut c_char, u64) -> i64,
    seek: unsafe extern "C" fn(*mut c_void, i64) -> i64,
    size: unsafe extern "C" fn(*mut c_void) -> i64,
    close: unsafe extern "C" fn(*mut c_void),
    cancel: Option<unsafe extern "C" fn(*mut c_void)>,
}

// libmpv serializes reads/seeks/size and closes each cookie once. No callback
// calls back into libmpv or waits on the UI.
unsafe extern "C" fn open_stream(
    data: *mut c_void,
    uri: *mut c_char,
    info: *mut StreamInfo,
) -> c_int {
    if unsafe { CStr::from_ptr(uri) } != STREAM {
        return -13; // MPV_ERROR_LOADING_FAILED
    }
    let input = unsafe { &*data.cast::<MediaInput>() }.clone();
    let stream = Box::into_raw(Box::new(StreamReader {
        input,
        chunks: HashMap::new(),
        offset: 0,
    }));
    unsafe {
        info.write(StreamInfo {
            cookie: stream.cast(),
            read: read_stream,
            seek: seek_stream,
            size: size_stream,
            close: close_stream,
            cancel: None,
        });
    }
    0
}

unsafe extern "C" fn read_stream(data: *mut c_void, buffer: *mut c_char, size: u64) -> i64 {
    let stream = unsafe { &mut *data.cast::<StreamReader>() };
    if size == 0 || stream.offset == stream.input.len() {
        return 0;
    }
    let remaining = match &stream.input {
        MediaInput::Memory(bytes) | MediaInput::LocalPreview(bytes, _) => &bytes[stream.offset..],
        MediaInput::Preview(input) => {
            let start = stream.offset / PREVIEW_CHUNK * PREVIEW_CHUNK;
            let chunk = if start == 0 {
                &input.head
            } else {
                match stream.chunks.entry(start) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let Some(bytes) = input.fetch(start) else {
                            return -1;
                        };
                        entry.insert(bytes)
                    }
                }
            };
            &chunk[stream.offset - start..]
        }
    };
    let count = (remaining.len() as u64).min(size) as usize;
    if count > 0 {
        unsafe { ptr::copy_nonoverlapping(remaining.as_ptr(), buffer.cast(), count) };
        stream.offset += count;
    }
    count as i64
}

unsafe extern "C" fn seek_stream(data: *mut c_void, offset: i64) -> i64 {
    let stream = unsafe { &mut *data.cast::<StreamReader>() };
    let Ok(index) = usize::try_from(offset) else {
        return -1;
    };
    if index > stream.input.len() {
        return -1;
    }
    stream.offset = index;
    offset
}

unsafe extern "C" fn size_stream(data: *mut c_void) -> i64 {
    unsafe { &*data.cast::<StreamReader>() }.input.len() as i64
}

unsafe extern "C" fn close_stream(data: *mut c_void) {
    drop(unsafe { Box::from_raw(data.cast::<StreamReader>()) });
}

#[repr(C)]
struct RenderParam {
    ty: c_int,
    data: *mut c_void,
}

impl RenderParam {
    fn new(ty: c_int, data: *const c_void) -> Self {
        Self {
            ty,
            data: data.cast_mut(),
        }
    }

    fn end() -> Self {
        Self::new(0, ptr::null())
    }
}

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *const c_void,
}

#[repr(C)]
struct EventProperty {
    name: *const c_char,
    format: c_int,
    data: *const c_void,
}

impl EventProperty {
    fn int64(&self) -> Option<i64> {
        if self.format != FORMAT_INT64 || self.data.is_null() {
            return None;
        }
        // mpv owns the properly aligned result until the next wait_event.
        Some(unsafe { *self.data.cast::<i64>() })
    }

    fn number(&self) -> f64 {
        if self.format != FORMAT_DOUBLE || self.data.is_null() {
            return 0.;
        }
        let value = unsafe { *self.data.cast::<f64>() };
        if value.is_finite() {
            value.max(0.)
        } else {
            0.
        }
    }

    fn flag(&self) -> bool {
        self.format == FORMAT_FLAG
            && !self.data.is_null()
            && unsafe { *self.data.cast::<c_int>() } != 0
    }
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
    entry_id: i64,
    insert_id: i64,
    insert_count: c_int,
}

type OpenStream = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamInfo) -> c_int;

// The library outlives all copied symbol addresses and player handles. These
// signatures mirror the C API in client.h, render.h and stream_cb.h.
struct Mpv {
    _library: Library,
    create: unsafe extern "C" fn() -> *mut c_void,
    init: unsafe extern "C" fn(*mut c_void) -> c_int,
    destroy: unsafe extern "C" fn(*mut c_void),
    set_option: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    observe: unsafe extern "C" fn(*mut c_void, u64, *const c_char, c_int) -> c_int,
    command: unsafe extern "C" fn(*mut c_void, u64, *const *const c_char) -> c_int,
    wait_event: unsafe extern "C" fn(*mut c_void, c_double) -> *const Event,
    add_stream: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void, OpenStream) -> c_int,
    render_create: unsafe extern "C" fn(*mut *mut c_void, *mut c_void, *mut RenderParam) -> c_int,
    render_update: unsafe extern "C" fn(*mut c_void) -> u64,
    render_frame: unsafe extern "C" fn(*mut c_void, *mut RenderParam) -> c_int,
    render_free: unsafe extern "C" fn(*mut c_void),
}

impl Mpv {
    fn shared() -> Result<&'static Self> {
        // mpv and its dependencies can own process-wide state. Releasing the
        // last native handle must not unload their code between attachments.
        static MPV: OnceLock<Result<Mpv, String>> = OnceLock::new();
        MPV.get_or_init(|| Self::load().map_err(|error| format!("{error:#}")))
            .as_ref()
            .map_err(|error| anyhow!("{error}"))
    }

    fn load() -> Result<Self> {
        let library = open_library()?;
        // Symbols are resolved from libmpv ABI major 2, using C declarations above.
        unsafe {
            let version =
                library.get::<unsafe extern "C" fn() -> c_ulong>(b"mpv_client_api_version")?();
            ensure!(
                version >> 16 == 2 && version >= MIN_API_VERSION,
                "old libmpv ABI"
            );
            Ok(Self {
                create: *library.get(b"mpv_create")?,
                init: *library.get(b"mpv_initialize")?,
                destroy: *library.get(b"mpv_terminate_destroy")?,
                set_option: *library.get(b"mpv_set_option_string")?,
                observe: *library.get(b"mpv_observe_property")?,
                command: *library.get(b"mpv_command_async")?,
                wait_event: *library.get(b"mpv_wait_event")?,
                add_stream: *library.get(b"mpv_stream_cb_add_ro")?,
                render_create: *library.get(b"mpv_render_context_create")?,
                render_update: *library.get(b"mpv_render_context_update")?,
                render_frame: *library.get(b"mpv_render_context_render")?,
                render_free: *library.get(b"mpv_render_context_free")?,
                _library: library,
            })
        }
    }
}

fn open_library() -> Result<Library> {
    #[cfg(target_os = "linux")]
    return Ok(unsafe { Library::new("libmpv.so.2") }?);

    #[cfg(target_os = "windows")]
    {
        use libloading::os::windows::{
            Library as WindowsLibrary, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        };
        let exe = std::env::current_exe()?;
        let directory = exe
            .parent()
            .ok_or_else(|| anyhow!("no executable directory"))?;
        let dll = directory.join("libmpv-2.dll");
        let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
        return Ok(unsafe { WindowsLibrary::load_with_flags(&dll, flags) }
            .with_context(|| format!("Could not load {}", dll.display()))?
            .into());
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    bail!("no media library for this platform")
}

fn check(code: c_int, operation: &str) -> Result<()> {
    ensure!(code >= 0, "{operation} (libmpv status {code})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use postline_core::Media;

    #[test]
    fn display_geometry_uses_source_dimensions_and_rotation() {
        assert_eq!(display_aspect(0, 1080, 0), None);
        assert_eq!(display_aspect(1920, 1080, 0), Some(16. / 9.));
        assert_eq!(display_aspect(1920, 1080, 90), Some(9. / 16.));
        assert_eq!(display_aspect(1920, 1080, 270), Some(9. / 16.));
        assert_eq!(display_aspect(1920, 1080, 180), Some(16. / 9.));
        assert_eq!(display_aspect(1001, 2003, 0), Some(1001. / 2003.));
    }

    #[test]
    fn render_target_preserves_display_aspect_with_a_bounded_pixel_budget() {
        assert_eq!(render_frame_size(1920, 1080), (768, 432));
        assert_eq!(render_frame_size(1080, 1920), (432, 768));
        assert_eq!(render_frame_size(1920, 1920), (576, 576));
        assert_eq!(render_frame_size(300, 200), (300, 200));
        assert_eq!(render_frame_size(0, 0), DEFAULT_FRAME_SIZE);
        assert_eq!(limit_frame_edge((768, 432), 480), (480, 270));
        assert_eq!(limit_frame_edge((200, 300), 480), (200, 300));
    }

    #[tokio::test]
    async fn leaving_the_viewport_cancels_an_in_flight_poster_range_request() {
        let (stop, mut cancel) = watch::channel(false);
        let (started, requested) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            preview_chunk(&mut cancel, Instant::now() + PREVIEW_DEADLINE, async {
                started.send(()).unwrap();
                std::future::pending::<Result<()>>().await
            })
            .await
        });
        requested.await.unwrap();
        stop.send_replace(true);
        assert!(tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .is_none());
    }

    #[test]
    #[ignore = "requires libmpv and POSTLINE_TEST_MEDIA_DIR with sample attachments"]
    fn embedded_playback_video_audio_seek_mute_and_replay() {
        fn wait(worker: &Worker, predicate: impl Fn(Status, bool) -> bool) -> Status {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                let (status, frame) = worker.snapshot();
                assert!(
                    !matches!(status.phase, Phase::Failed | Phase::MissingLibrary),
                    "{status:?}"
                );
                let has_picture = frame
                    .as_ref()
                    .and_then(|image| image.as_bytes(0))
                    .is_some_and(|bytes| {
                        bytes
                            .chunks_exact(4)
                            .any(|pixel| pixel[3] == 255 && pixel[..3] != [0, 0, 0])
                    });
                if predicate(status, has_picture) {
                    return status;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for media state: {status:?}"
                );
                std::thread::sleep(Duration::from_millis(16));
            }
        }

        let fixture_dir =
            std::path::PathBuf::from(std::env::var_os("POSTLINE_TEST_MEDIA_DIR").unwrap());
        for name in [
            "clip.mp4",
            "clip.webm",
            "clip.mov",
            "clip.mkv",
            "clip.avi",
            "clip.ogv",
            "track.mp3",
            "track.opus",
            "track.m4a",
            "track.aac",
            "track.wav",
            "track.flac",
            "track.ogg",
            "track.mka",
            "track.weba",
        ] {
            eprintln!("Testing {name}");
            let format = Format::for_media(&Media {
                original_name: name.into(),
                ..Media::default()
            })
            .unwrap();
            let bytes = std::fs::read(fixture_dir.join(name)).unwrap();
            let worker = Worker::start(format, Arc::new(bytes), true, false).unwrap();
            let ready = wait(&worker, |status, has_frame| {
                status.phase == Phase::Ready
                    && status.seekable
                    && status.duration > 1.
                    && (format.kind == Kind::Audio || has_frame)
            });
            if name == "clip.mp4" {
                worker.send(Command::VideoVisible(false));
                wait(&worker, |status, _| status.time > 0.25);
                assert!(worker.snapshot().1.is_none());
                worker.send(Command::VideoVisible(true));
                wait(&worker, |_, has_frame| has_frame);
            }
            worker.send(Command::TogglePause);
            wait(&worker, |status, _| status.paused);
            worker.send(Command::SeekPercent(50.));
            wait(&worker, |status, _| {
                (status.time / ready.duration - 0.5).abs() < 0.12
            });
            worker.send(Command::Volume(35.));
            worker.send(Command::ToggleMute);
            wait(&worker, |status, _| status.muted);
            worker.send(Command::TogglePause);
            wait(&worker, |status, _| status.ended);
            worker.send(Command::TogglePause);
            wait(&worker, |status, _| {
                !status.ended && !status.paused && status.time < 1.
            });
            worker.join();
        }
    }
}
