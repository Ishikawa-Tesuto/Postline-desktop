//! Client-side speech activity for the microphone already published to WebRTC.
use std::time::{Duration, Instant};

pub(super) const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
const RELEASE_DELAY: Duration = Duration::from_millis(220);
pub(super) const MIN_THRESHOLD_DB: i8 = -60;
pub(super) const MAX_THRESHOLD_DB: i8 = -20;
pub(super) const DEFAULT_THRESHOLD_DB: i8 = -34;
const HYSTERESIS: f64 = 0.6;

pub(super) fn clamp_threshold(db: i8) -> i8 {
    db.clamp(MIN_THRESHOLD_DB, MAX_THRESHOLD_DB)
}

pub(super) struct Activity {
    last_voice: Option<Instant>,
    start_level: f64,
}

impl Default for Activity {
    fn default() -> Self { Self::with_threshold(DEFAULT_THRESHOLD_DB) }
}

impl Activity {
    pub(super) fn with_threshold(db: i8) -> Self {
        Self { last_voice: None, start_level: 10_f64.powf(f64::from(clamp_threshold(db)) / 20.) }
    }

    pub(super) fn set_threshold(&mut self, db: i8) {
        self.start_level = 10_f64.powf(f64::from(clamp_threshold(db)) / 20.);
        // Clear hangover from the old threshold. The next sample is decisive.
        self.reset();
    }

    pub(super) fn sample(&mut self, level: Option<f64>, now: Instant) -> bool {
        let threshold = if self.last_voice.is_some() {
            self.start_level * HYSTERESIS
        } else {
            self.start_level
        };
        if level.is_some_and(|level| level.is_finite() && level >= threshold) {
            self.last_voice = Some(now);
        } else if self
            .last_voice
            .is_some_and(|last| now.duration_since(last) >= RELEASE_DELAY)
        {
            self.reset();
        }
        self.last_voice.is_some()
    }

    pub(super) fn reset(&mut self) {
        self.last_voice = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_speech_starts_on_the_first_sample_and_survives_short_pauses() {
        let start = Instant::now();
        let mut activity = Activity::default();
        assert!(!activity.sample(Some(0.01), start));
        assert!(activity.sample(Some(0.04), start));
        assert!(activity.sample(Some(0.015), start + Duration::from_millis(50)));
        assert!(activity.sample(None, start + Duration::from_millis(100)));
        assert!(!activity.sample(Some(0.0), start + Duration::from_millis(270)));
    }

    #[test]
    fn threshold_changes_only_local_detection_with_hysteresis() {
        let now = Instant::now();
        let mut activity = Activity::with_threshold(-20);
        assert!(!activity.sample(Some(0.03), now));
        activity.set_threshold(-40);
        assert!(activity.sample(Some(0.03), now));
        assert!(activity.sample(Some(0.008), now + Duration::from_millis(50)));
        activity.set_threshold(-20);
        assert!(!activity.sample(Some(0.03), now));
        assert!(!activity.sample(Some(f64::INFINITY), now));
        assert_eq!(clamp_threshold(-100), MIN_THRESHOLD_DB);
        assert_eq!(clamp_threshold(0), MAX_THRESHOLD_DB);
    }

    #[test]
    fn muting_releases_the_indicator_without_waiting_for_silence() {
        let start = Instant::now();
        let mut activity = Activity::default();
        assert!(activity.sample(Some(0.04), start));
        activity.reset();
        assert!(!activity.sample(None, start));
        assert!(!activity.sample(Some(0.015), start));
    }
}
