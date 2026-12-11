use std::{sync::Arc, time::Duration};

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

impl Workspace {
    pub(super) fn play_voice_cue(&mut self, cue: Cue) {
        if let Some(queue) = &self.voice.cue_playback {
            match queue.try_send(cue) {
                Ok(()) | Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => return,
                Err(tokio::sync::mpsc::error::TrySendError::Closed(cue)) => self.start_voice_cues(cue),
            }
        } else {
            self.start_voice_cues(cue);
        }
    }

    fn start_voice_cues(&mut self, first: Cue) {
        let (sender, mut receiver) = tokio::sync::mpsc::channel::<Cue>(4);
        self.voice.cue_playback = Some(sender);
        self.runtime.spawn(async move {
            let mut cue = first;
            loop {
                if !play(Arc::new(cue.bytes().to_vec())).await { break; }
                let Some(next) = receiver.recv().await else { break; };
                cue = next;
            }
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
