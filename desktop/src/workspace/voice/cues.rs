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

impl Workspace {
    pub(super) fn play_voice_cue(&mut self, cue: Cue) {
        if let Some(task) = self.voice.cue_playback.take() {
            task.abort();
        }
        let task = self.runtime.spawn(async move {
            let media = Media {
                mime: "audio/wav".into(),
                ..Media::default()
            };
            let Some(format) = Format::for_media(&media) else {
                return;
            };
            let Ok(worker) = Worker::start(format, Arc::new(cue.bytes().to_vec()), false, false)
            else {
                return;
            };
            let mut updates = worker.updates();
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let (status, _) = worker.snapshot();
                    if status.ended || matches!(status.phase, Phase::Failed | Phase::MissingLibrary)
                    {
                        break;
                    }
                    if updates.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await;
        });
        self.voice.cue_playback = Some(task.abort_handle());
    }
}

impl Workspace {
    pub(in crate::workspace) fn stop_direct_ring(&mut self) {
        if let Some(task) = self.voice.ring_playback.take() {
            task.abort();
        }
    }

    pub(in crate::workspace) fn play_direct_ring(&mut self, outgoing: bool) {
        self.stop_direct_ring();
        self.voice.ring_playback = Some(
            self.runtime
                .spawn(async move {
                    let media = Media {
                        mime: "audio/wav".into(),
                        ..Media::default()
                    };
                    let Some(format) = Format::for_media(&media) else {
                        return;
                    };
                    let bytes = Arc::new(if outgoing {
                        include_bytes!("../../../assets/voice/ringback.wav").to_vec()
                    } else {
                        include_bytes!("../../../assets/voice/ring.wav").to_vec()
                    });
                    loop {
                        let Ok(worker) = Worker::start(format, bytes.clone(), false, false) else {
                            return;
                        };
                        let mut updates = worker.updates();
                        let played = tokio::time::timeout(Duration::from_secs(2), async {
                            loop {
                                let (status, _) = worker.snapshot();
                                if matches!(status.phase, Phase::Failed | Phase::MissingLibrary) {
                                    return false;
                                }
                                if status.ended {
                                    return true;
                                }
                                if updates.changed().await.is_err() {
                                    return false;
                                }
                            }
                        })
                        .await
                        .is_ok_and(|finished| finished);
                        if !played {
                            return;
                        }
                        drop(worker);
                        tokio::time::sleep(Duration::from_millis(1_400)).await;
                    }
                })
                .abort_handle(),
        );
    }
}
