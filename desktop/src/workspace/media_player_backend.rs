//! libmpv lives on one worker thread. GPUI sees only controls, state, and the latest frame.
use super::media_player_format::{Format, Kind};
use anyhow::{anyhow, bail, ensure, Result};
use gpui::RenderImage;
use libloading::Library;
use std::{
    ffi::{c_char, c_double, c_int, c_ulong, c_void, CStr, CString},
    ptr, slice,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

const STREAM: &CStr = c"postline://attachment";
const MIN_API_VERSION: c_ulong = (2 << 16) | 3;
const EVENT_SHUTDOWN: c_int = 1;
const EVENT_COMMAND_REPLY: c_int = 5;
const EVENT_END_FILE: c_int = 7;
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
const FRAME_READY: u64 = 1;
const WIDTH: usize = 768;
const HEIGHT: usize = 432;

pub(super) enum Command {
    TogglePause,
    SeekPercent(f64),
    SeekRelative(f64),
    Volume(f64),
    ToggleMute,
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
}

impl Worker {
    pub fn start(format: Format, bytes: Vec<u8>) -> Result<Self> {
        let (commands, receiver) = mpsc::channel();
        let latest = Arc::new(Mutex::new(Latest::default()));
        let output = latest.clone();
        std::thread::Builder::new()
            .name("postline-media".into())
            .spawn(move || {
                let phase = if !format.matches_header(&bytes) {
                    Phase::Failed
                } else if let Ok(api) = Mpv::load() {
                    match play(&api, format, bytes, receiver, &output) {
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
            })?;
        Ok(Self { commands, latest })
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn snapshot(&self) -> (Status, Option<Arc<RenderImage>>) {
        let mut latest = self.latest.lock().expect("media state lock");
        (latest.status, latest.frame.take())
    }
}

fn play(
    api: &Mpv,
    format: Format,
    bytes: Vec<u8>,
    receiver: mpsc::Receiver<Command>,
    output: &Mutex<Latest>,
) -> Result<()> {
    let player = Player::new(api, format, bytes)?;
    let mut status = Status::default();
    let mut file_loaded = false;
    let mut track_present = false;
    let start = Instant::now();
    let mut pixels = Vec::new();
    let mut frame_due = Instant::now();
    loop {
        match receiver.recv_timeout(Duration::from_millis(8)) {
            Ok(command) => {
                player.control(command, status);
                for command in receiver.try_iter() {
                    player.control(command, status);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let mut frame = None;
        if !player.render.is_null() && Instant::now() >= frame_due {
            // No waiting for vsync on this thread. Publish only the latest frame.
            let update = unsafe { (api.render_update)(player.render) };
            if update & FRAME_READY != 0 {
                frame = Some(player.frame(&mut pixels)?);
                frame_due = Instant::now() + Duration::from_millis(30);
            }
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
                        _ => {}
                    }
                }
                EVENT_END_FILE if !event.data.is_null() => {
                    let end = unsafe { &*event.data.cast::<EndFile>() };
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
        let mut latest = output.lock().expect("media state lock");
        latest.status = status;
        if frame.is_some() {
            latest.frame = frame;
        }
    }
}

struct Player<'a> {
    api: &'a Mpv,
    handle: *mut c_void,
    render: *mut c_void,
    // The registered protocol may open a reader on mpv's demux thread. Its
    // context must stay at a stable address until terminate_destroy returns.
    bytes: Box<Arc<[u8]>>,
}

impl<'a> Player<'a> {
    fn new(api: &'a Mpv, format: Format, bytes: Vec<u8>) -> Result<Self> {
        let handle = unsafe { (api.create)() };
        ensure!(!handle.is_null(), "could not create libmpv instance");
        let mut player = Self {
            api,
            handle,
            render: ptr::null_mut(),
            bytes: Box::new(bytes.into()),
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
        // Use mpv's timed null output in tests to exercise the audio clock
        // without relying on the machine's speakers or audio server.
        #[cfg(test)]
        player.option(c"ao", c"null")?;
        match format.kind {
            Kind::Audio => player.option(c"vid", c"no")?,
            Kind::Video => player.option(c"vo", c"libmpv")?,
        }
        check(unsafe { (api.init)(handle) }, "mpv_initialize")?;
        check(
            unsafe {
                (api.add_stream)(
                    handle,
                    c"postline".as_ptr(),
                    ptr::from_mut(player.bytes.as_mut()).cast(),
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

    fn frame(&self, pixels: &mut Vec<u32>) -> Result<Arc<RenderImage>> {
        pixels.resize(WIDTH * HEIGHT, 0);
        let size = [WIDTH as c_int, HEIGHT as c_int];
        let stride = WIDTH * 4;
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
        let frame = image::RgbaImage::from_raw(WIDTH as u32, HEIGHT as u32, bytes)
            .ok_or_else(|| anyhow!("invalid media frame size"))?;
        Ok(Arc::new(RenderImage::new(vec![image::Frame::new(frame)])))
    }
}

impl Drop for Player<'_> {
    fn drop(&mut self) {
        // Render context and stream callbacks must be gone before unloading libmpv.
        unsafe {
            if !self.render.is_null() {
                (self.api.render_free)(self.render);
            }
            (self.api.destroy)(self.handle);
        }
    }
}

struct StreamReader {
    bytes: Arc<[u8]>,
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
    let bytes = unsafe { &*data.cast::<Arc<[u8]>>() }.clone();
    let stream = Box::into_raw(Box::new(StreamReader { bytes, offset: 0 }));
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
    let remaining = &stream.bytes[stream.offset..];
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
    if index > stream.bytes.len() {
        return -1;
    }
    stream.offset = index;
    offset
}

unsafe extern "C" fn size_stream(data: *mut c_void) -> i64 {
    unsafe { &*data.cast::<StreamReader>() }.bytes.len() as i64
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
        return Ok(unsafe { WindowsLibrary::load_with_flags(dll, flags) }?.into());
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
            let worker = Worker::start(format, bytes).unwrap();
            let ready = wait(&worker, |status, has_frame| {
                status.phase == Phase::Ready
                    && status.seekable
                    && status.duration > 1.
                    && (format.kind == Kind::Audio || has_frame)
            });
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
        }
    }
}
