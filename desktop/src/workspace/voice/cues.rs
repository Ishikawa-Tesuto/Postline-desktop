use std::{collections::VecDeque, future::Future, sync::Arc, time::Duration};
use tokio::{runtime::Handle, task::JoinHandle};

use postline_core::Media;

use super::super::{
    media_player_backend::{Phase, Worker},
    media_player_format::Format,
    Workspace,
};

pub(super) enum Cue {
    Join,
    Leave,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

impl Cue {
    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Join => include_bytes!("../../../assets/voice/join.wav"),
            Self::Leave => include_bytes!("../../../assets/voice/leave.wav"),
            Self::Mute => include_bytes!("../../../assets/voice/mute.wav"),
            Self::Unmute => include_bytes!("../../../assets/voice/unmute.wav"),
            Self::Deafen => include_bytes!("../../../assets/voice/deafen.wav"),
            Self::Undeafen => include_bytes!("../../../assets/voice/undeafen.wav"),
        }
    }
}

async fn play(bytes: Arc<Vec<u8>>) -> bool {
    let media = Media { mime: "audio/wav".into(), ..Media::default() };
    let Some(format) = Format::for_media(&media) else { return false; };
    let Ok(worker) = Worker::start(format, bytes, false, false) else { return false; };
    let mut updates = worker.updates();
    let finished = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (status, _) = worker.snapshot();
            if matches!(status.phase, Phase::Failed | Phase::MissingLibrary) { return false; }
            if status.ended { return true; }
            if updates.changed().await.is_err() { return false; }
        }
    }).await.unwrap_or(false);
    if finished {
        // Keep the output alive briefly after EOF for devices with a playback buffer.
        tokio::time::sleep(Duration::from_millis(160)).await;
    }
    finished
}

// Each libmpv worker has its own output stream. Keep handles only for sounds
// already playing, never a backlog of events to replay after a busy call.
const MAX_ACTIVE_CUES: usize = 6;

#[derive(Default)]
pub(super) struct CuePlayback {
    active: VecDeque<JoinHandle<bool>>,
}

impl CuePlayback {
    fn start(&mut self, runtime: &Handle, sound: impl Future<Output = bool> + Send + 'static) {
        self.active.retain(|task| !task.is_finished());
        if self.active.len() == MAX_ACTIVE_CUES {
            if let Some(oldest) = self.active.pop_front() {
                oldest.abort();
            }
        }
        self.active.push_back(runtime.spawn(sound));
    }
}

impl Drop for CuePlayback {
    fn drop(&mut self) {
        for task in &self.active {
            task.abort();
        }
    }
}

impl Workspace {
    pub(super) fn play_voice_cue(&mut self, cue: Cue) {
        self.voice.cue_playback.start(&self.runtime, async move {
            play(Arc::new(cue.bytes().to_vec())).await
        });
    }

    pub(in crate::workspace) fn stop_direct_ring(&mut self) {
        if let Some(task) = self.voice.ring_playback.take() {
            task.abort();
        }
    }

    pub(in crate::workspace) fn play_direct_ring(&mut self, outgoing: bool) {
        self.stop_direct_ring();
        let bytes = Arc::new(if outgoing {
            include_bytes!("../../../assets/voice/ringback.wav").to_vec()
        } else {
            include_bytes!("../../../assets/voice/ring.wav").to_vec()
        });
        self.voice.ring_playback = Some(self.runtime.spawn(async move {
            while play(bytes.clone()).await {
                tokio::time::sleep(Duration::from_millis(1_200)).await;
            }
        }).abort_handle());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_cues_start_while_previous_sounds_are_still_playing() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            let mut playback = CuePlayback::default();
            let mut playing = Vec::new();
            for _ in 0..=MAX_ACTIVE_CUES {
                let (started, ready) = tokio::sync::oneshot::channel();
                playback.start(runtime.handle(), async move {
                    let _ = started.send(());
                    std::future::pending().await
                });
                tokio::time::timeout(Duration::from_secs(1), ready).await.unwrap().unwrap();
                playing.push(playback.active.back().unwrap().abort_handle());
            }
            tokio::task::yield_now().await;
            assert_eq!(playback.active.len(), MAX_ACTIVE_CUES);
            assert!(playing[0].is_finished());
            assert!(playing[1..].iter().all(|task| !task.is_finished()));
            drop(playback);
            tokio::task::yield_now().await;
            assert!(playing.iter().all(|task| task.is_finished()));
        });
    }

    #[test]
    #[ignore = "requires libmpv; uses the timed null output"]
    fn overlapping_wav_cues_reach_eof() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            let mut playback = CuePlayback::default();
            for cue in [Cue::Join, Cue::Mute, Cue::Unmute] {
                playback.start(runtime.handle(), play(Arc::new(cue.bytes().to_vec())));
            }
            assert_eq!(playback.active.len(), 3);
            while let Some(task) = playback.active.pop_front() {
                assert!(task.await.unwrap());
            }
        });
    }
}
