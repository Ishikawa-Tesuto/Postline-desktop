//! Client-side speech activity for the microphone already published to WebRTC.
use std::time::{Duration, Instant};

pub(super) const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
const RELEASE_DELAY: Duration = Duration::from_millis(220);
const START_LEVEL: f64 = 0.02;
const CONTINUE_LEVEL: f64 = 0.012;

#[derive(Default)]
pub(super) struct Activity {
    last_voice: Option<Instant>,
}

impl Activity {
    pub(super) fn sample(&mut self, level: Option<f64>, now: Instant) -> bool {
        let threshold = if self.last_voice.is_some() {
            CONTINUE_LEVEL
        } else {
            START_LEVEL
        };
        if level.is_some_and(|level| level >= threshold) {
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
    fn muting_releases_the_indicator_without_waiting_for_silence() {
        let start = Instant::now();
        let mut activity = Activity::default();
        assert!(activity.sample(Some(0.04), start));
        activity.reset();
        assert!(!activity.sample(None, start));
        assert!(!activity.sample(Some(0.015), start));
    }
}
