//! Postline's opt-in CPU-side diagnostics. No frame requests, user data,
//! synchronous logging on the UI thread, or extra runtime dependencies.
use std::{
    collections::BTreeMap,
    io::{self, Write},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const PERIOD: Duration = Duration::from_secs(5);
const QUEUE_CAP: usize = 4096;
const SAMPLE_CAP: usize = 8192;
static RECORDER: OnceLock<Recorder> = OnceLock::new();

struct Recorder {
    origin: Instant,
    sender: SyncSender<Event>,
    dropped: Arc<AtomicU64>,
}

enum Event {
    Duration(&'static str, Duration),
    Mark(&'static str, Duration),
    Stop,
}

/// Owns the reporter thread and flushes its final report at normal shutdown.
pub struct Run(Option<(SyncSender<Event>, JoinHandle<()>)>);

impl Drop for Run {
    fn drop(&mut self) {
        if let Some((sender, worker)) = self.0.take() {
            // Only at process shutdown, never on the drawing hot path.
            let _ = sender.send(Event::Stop);
            let _ = worker.join();
        }
    }
}

/// Start a diagnostic session from main, only when POSTLINE_PERF=1.
/// Keep the returned guard alive for the entire application lifetime.
pub fn start() -> Run {
    if std::env::var("POSTLINE_PERF").ok().as_deref() != Some("1")
        || RECORDER.get().is_some()
    {
        return Run(None);
    }
    let origin = Instant::now();
    let (sender, receiver) = mpsc::sync_channel(QUEUE_CAP);
    let dropped = Arc::new(AtomicU64::new(0));
    let worker_dropped = dropped.clone();
    let Ok(worker) = thread::Builder::new()
        .name("postline-perf".into())
        .spawn(move || report_loop(receiver, origin, worker_dropped))
    else {
        return Run(None);
    };
    let guard = Run(Some((sender.clone(), worker)));
    if RECORDER.set(Recorder { origin, sender, dropped }).is_err() {
        return Run(None);
    }
    mark("startup.main");
    guard
}

fn emit(event: Event) {
    if let Some(recorder) = RECORDER.get() {
        if matches!(recorder.sender.try_send(event), Err(TrySendError::Full(_))) {
            recorder.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Capture a timestamp only when diagnostics are active.
pub fn timer() -> Option<Instant> {
    RECORDER.get().map(|_| Instant::now())
}

/// Record an elapsed duration, when the supplied timer was enabled.
pub fn record_since(name: &'static str, started: Option<Instant>) {
    if let Some(started) = started {
        emit(Event::Duration(name, started.elapsed()));
    }
}

/// A scope timer; the measurement ends when the value is dropped.
pub struct Span {
    name: &'static str,
    started: Option<Instant>,
}

impl Drop for Span {
    fn drop(&mut self) {
        record_since(self.name, self.started);
    }
}

/// Measure a fixed, non-user-specific operation name without blocking.
pub fn span(name: &'static str) -> Span {
    Span { name, started: timer() }
}

/// Record a milestone relative to entry into main (not OS process creation).
pub fn mark(name: &'static str) {
    if let Some(recorder) = RECORDER.get() {
        emit(Event::Mark(name, recorder.origin.elapsed()));
    }
}

fn first(flag: &AtomicBool, name: &'static str) {
    if RECORDER.get().is_some() && !flag.swap(true, Ordering::Relaxed) {
        mark(name);
    }
}

/// First completed base-view build, which may still be the login screen.
pub fn first_base() {
    static SEEN: AtomicBool = AtomicBool::new(false);
    first(&SEEN, "startup.first_base_build");
}

/// First completed base-view build with an authenticated session.
pub fn first_authenticated_base() {
    static SEEN: AtomicBool = AtomicBool::new(false);
    first(&SEEN, "startup.first_authenticated_base_build");
}

/// First return from the platform draw call, not physical screen presentation.
pub fn first_present() {
    static SEEN: AtomicBool = AtomicBool::new(false);
    first(&SEEN, "startup.first_present_returned");
}

/// First successful session UI setup (does not imply a fully loaded chat).
pub fn first_session() {
    static SEEN: AtomicBool = AtomicBool::new(false);
    first(&SEEN, "startup.first_session_setup");
}

/// First accepted main-chat snapshot (may come from the local timeline cache).
pub fn first_history() {
    static SEEN: AtomicBool = AtomicBool::new(false);
    first(&SEEN, "startup.first_history_applied");
}

#[derive(Default)]
struct Stats {
    count: u64,
    total_ms: f64,
    max_ms: f64,
    over_60: u64,
    over_144: u64,
    samples: Vec<f64>,
}

impl Stats {
    fn add(&mut self, duration: Duration) {
        let ms = duration.as_secs_f64() * 1000.0;
        self.count += 1;
        self.total_ms += ms;
        self.max_ms = self.max_ms.max(ms);
        self.over_60 += (ms > 1000.0 / 60.0) as u64;
        self.over_144 += (ms > 1000.0 / 144.0) as u64;
        // Bounded storage; retain the most recent SAMPLE_CAP observations.
        if self.samples.len() < SAMPLE_CAP {
            self.samples.push(ms);
        } else {
            let index = ((self.count - 1) % SAMPLE_CAP as u64) as usize;
            self.samples[index] = ms;
        }
    }

    fn percentile(&self, percent: usize) -> f64 {
        if self.samples.is_empty() { return 0.0; }
        let index = (self.samples.len() * percent).div_ceil(100).saturating_sub(1);
        self.samples[index.min(self.samples.len() - 1)]
    }
}

fn flush(
    stats: &mut BTreeMap<&'static str, Stats>,
    dropped: &AtomicU64,
    origin: Instant,
    interval: Instant,
    now: Instant,
) {
    let lost = dropped.swap(0, Ordering::Relaxed);
    if stats.is_empty() && lost == 0 { return; }
    let mut out = io::stderr().lock();
    let end = now.duration_since(origin).as_secs_f64();
    let seconds = now.duration_since(interval).as_secs_f64();
    let _ = writeln!(out, "POSTLINE_PERF interval end_s={end:.3} seconds={seconds:.3} dropped={lost}");
    for (name, mut value) in std::mem::take(stats) {
        value.samples.sort_unstable_by(f64::total_cmp);
        let _ = writeln!(out,
            "POSTLINE_PERF metric name={name} n={} sampled={} mean_ms={:.3} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3} max_ms={:.3} over_60={} over_144={}",
            value.count, value.samples.len(), value.total_ms / value.count as f64,
            value.percentile(50), value.percentile(95), value.percentile(99), value.max_ms,
            value.over_60, value.over_144);
    }
}

fn report_loop(receiver: Receiver<Event>, origin: Instant, dropped: Arc<AtomicU64>) {
    let _ = writeln!(io::stderr().lock(),
        "POSTLINE_PERF start pid={} profile={} os={} arch={}",
        std::process::id(), if cfg!(debug_assertions) { "debug_assertions" } else { "optimized" },
        std::env::consts::OS, std::env::consts::ARCH);
    let mut stats = BTreeMap::<&'static str, Stats>::new();
    let mut interval = Instant::now();
    loop {
        let remaining = PERIOD.saturating_sub(interval.elapsed());
        let stop = match receiver.recv_timeout(remaining) {
            Ok(Event::Duration(name, duration)) => { stats.entry(name).or_default().add(duration); false }
            Ok(Event::Mark(name, duration)) => {
                let _ = writeln!(io::stderr().lock(), "POSTLINE_PERF mark name={name} ms={:.3}", duration.as_secs_f64() * 1000.0);
                false
            }
            Ok(Event::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => true,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
        };
        if stop || interval.elapsed() >= PERIOD {
            let now = Instant::now();
            flush(&mut stats, &dropped, origin, interval, now);
            interval = now;
        }
        if stop { break; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_and_budget_counts() {
        let mut stats = Stats::default();
        for ms in 1..=100 { stats.add(Duration::from_millis(ms)); }
        stats.samples.sort_unstable_by(f64::total_cmp);
        assert_eq!(stats.percentile(50), 50.0);
        assert_eq!(stats.percentile(95), 95.0);
        assert_eq!(stats.percentile(99), 99.0);
        assert_eq!(stats.over_60, 84);
        assert_eq!(stats.over_144, 94);
        assert_eq!(stats.max_ms, 100.0);
    }

    #[test]
    fn bounded_samples_preserve_counts() {
        let mut stats = Stats::default();
        for _ in 0..SAMPLE_CAP + 10 { stats.add(Duration::from_millis(2)); }
        assert_eq!(stats.samples.len(), SAMPLE_CAP);
        assert_eq!(stats.count, SAMPLE_CAP as u64 + 10);
    }
}
