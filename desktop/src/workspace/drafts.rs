//! Local, per-account composer drafts. Keep them off the UI thread while typing.
//! No auth tokens or account secrets are stored in this file.
use crate::locale::tr;
use gpui::{Context, Focusable, Window};
use postline_core::Embed;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::Workspace;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct DraftEntry {
    pub text: String,
    pub reply_to: Option<u64>,
    #[serde(deserialize_with = "postline_core::deserialize_media")]
    pub media: Vec<postline_core::Media>,
}

/// One logical message. Keep the nonce across failures/restarts: only new
/// messages get a new nonce. In-flight sends become manually retryable on load.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Outgoing {
    pub nonce: String,
    pub content: String,
    pub embeds: Vec<Embed>,
    pub reply_to: Option<u64>,
    #[serde(deserialize_with = "postline_core::deserialize_media")]
    pub media: Vec<postline_core::Media>,
    pub sending: bool,
    pub error: Option<String>,
}

impl Default for Outgoing {
    fn default() -> Self {
        Self {
            nonce: String::new(),
            content: String::new(),
            embeds: Vec::new(),
            reply_to: None,
            media: Vec::new(),
            sending: false,
            error: None,
        }
    }
}

static NEXT_NONCE: AtomicU64 = AtomicU64::new(0);

pub(super) fn next_nonce() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let next = NEXT_NONCE.fetch_add(1, Ordering::Relaxed);
    format!("p{:x}_{:x}_{:x}", nanos, std::process::id(), next)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct DraftFile {
    drafts: HashMap<String, DraftEntry>,
    embeds: HashMap<String, Vec<Embed>>,
    outbox: HashMap<String, Vec<Outgoing>>,
}

fn draft_path(user_id: &str) -> Option<PathBuf> {
    if user_id.is_empty()
        || !user_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return None;
    }
    Some(
        dirs::data_local_dir()?
            .join("postline")
            .join("drafts")
            .join(format!("{user_id}.json")),
    )
}

fn read_file(user_id: &str) -> DraftFile {
    let Some(path) = draft_path(user_id) else {
        return DraftFile::default();
    };
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Tickets are issued while capturing state on the UI thread. Workers may run in
/// any order; the mutex serializes commits and the revision rejects stale ones.
#[derive(Default)]
pub(super) struct DraftWriter {
    next_revision: AtomicU64,
    committed: Mutex<HashMap<PathBuf, u64>>,
}

pub(super) struct DraftWrite {
    path: PathBuf,
    revision: u64,
    file: DraftFile,
}

impl DraftWriter {
    fn ticket(&self, path: PathBuf, file: DraftFile) -> DraftWrite {
        DraftWrite {
            path,
            file,
            revision: self.next_revision.fetch_add(1, Ordering::Relaxed) + 1,
        }
    }

    pub(super) fn snapshot(
        &self,
        user_id: &str,
        drafts: HashMap<String, DraftEntry>,
        embeds: HashMap<String, Vec<Embed>>,
        outbox: HashMap<String, Vec<Outgoing>>,
    ) -> std::io::Result<DraftWrite> {
        let path =
            draft_path(user_id).ok_or_else(|| std::io::Error::other("invalid draft path"))?;
        Ok(self.ticket(
            path,
            DraftFile {
                drafts,
                embeds,
                outbox,
            },
        ))
    }

    pub(super) fn commit(&self, request: DraftWrite) -> std::io::Result<()> {
        let mut committed = self
            .committed
            .lock()
            .map_err(|_| std::io::Error::other("draft writer lock poisoned"))?;
        if committed
            .get(&request.path)
            .is_some_and(|revision| *revision >= request.revision)
        {
            // A newer complete snapshot already contains (or acknowledges) this send.
            return Ok(());
        }
        let folder = request
            .path
            .parent()
            .ok_or_else(|| std::io::Error::other("invalid draft folder"))?;
        fs::create_dir_all(folder)?;
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(&mut temp, &request.file).map_err(std::io::Error::other)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(&request.path).map_err(|err| err.error)?;
        committed.insert(request.path.clone(), request.revision);
        #[cfg(unix)]
        fs::File::open(folder)?.sync_all()?;
        Ok(())
    }
}

impl Workspace {
    pub(super) fn load_account_drafts(&mut self) {
        let Some(user_id) = self
            .session
            .as_ref()
            .map(|session| session.user.id.as_str())
        else {
            return;
        };
        let file = read_file(user_id);
        self.drafts = file.drafts;
        self.embed_drafts = file.embeds;
        self.outbox = file.outbox;
        // A crash or shutdown leaves an uncertain delivery, not a new message.
        for items in self.outbox.values_mut() {
            for item in items.iter_mut() {
                item.sending = false;
                item.error = Some(tr("app.delivery_is_unknown_you_can_retry_safely").into());
            }
        }
        self.draft_revision = 0;
    }

    /// Record text for the currently selected conversation, but never record the
    /// editing input in place of the normal composer draft.
    pub(super) fn capture_composer_draft(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.channel.as_ref() else {
            return;
        };
        // A linked voice channel has its composer in the floating chat.
        if self.is_linked_voice_chat(&channel.id)
            || channel.server_id.as_ref().and_then(|id| self.server_cache.entries.get(id))
                .is_some_and(|server| server.channels.iter().any(|voice| {
                    voice.linked_text_channel_id.as_deref() == Some(channel.id.as_str())
                }))
        {
            return;
        }
        let value = self.draft.read(cx).value().to_string();
        let entry = self.drafts.entry(channel.id.clone()).or_default();
        if entry.text == value {
            return;
        }
        entry.text = value;
        self.schedule_draft_save(cx);
    }

    pub(super) fn restore_composer_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.channel.as_ref() else {
            return;
        };
        let text = self
            .drafts
            .get(&channel.id)
            .map(|entry| entry.text.clone())
            .unwrap_or_default();
        self.draft
            .update(cx, |input, cx| input.set_value(text.clone(), window, cx));
    }

    pub(super) fn reply_to_message(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel_id) = self.channel.as_ref().map(|channel| channel.id.clone()) else {
            return;
        };
        if self.editing.is_some() {
            self.finish_edit(window, cx);
        }
        self.set_reply_for(channel_id, Some(id), cx);
        self.draft.focus_handle(cx).focus(window);
    }

    pub(super) fn set_reply_for(&mut self, channel: String, id: Option<u64>, cx: &mut Context<Self>) {
        self.drafts.entry(channel).or_default().reply_to = id;
        self.schedule_draft_save(cx);
        cx.notify();
    }

    pub(super) fn reply_target(&self) -> Option<u64> {
        self.channel
            .as_ref()
            .and_then(|channel| self.drafts.get(&channel.id))
            .and_then(|entry| entry.reply_to)
    }

    /// Coalesce rapid input events; file writes run on a Tokio blocking thread.
    pub(super) fn schedule_draft_save(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        self.draft_revision = self.draft_revision.wrapping_add(1);
        let revision = self.draft_revision;
        let account_revision = self.account_revision;
        let user_id = session.user.id.clone();
        let writer = self.draft_writer.clone();
        let runtime = self.runtime.clone();
        let timeout = cx.background_executor().timer(Duration::from_millis(650));
        cx.spawn(async move |view, cx| {
            timeout.await;
            let snapshot = view
                .update(cx, |view, _| {
                    if view.account_revision != account_revision || view.draft_revision != revision
                    {
                        return None;
                    }
                    Some(writer.snapshot(
                        &user_id,
                        view.drafts.clone(),
                        view.embed_drafts.clone(),
                        view.outbox.clone(),
                    ))
                })
                .ok()
                .flatten();
            if let Some(snapshot) = snapshot {
                let _ = runtime
                    .spawn_blocking(move || {
                        let result = snapshot.and_then(|request| writer.commit(request));
                        if let Err(error) = result {
                            eprintln!("[Postline] Could not save message drafts: {error}");
                        }
                    })
                    .await;
            }
        })
        .detach();
    }

    pub(super) fn flush_drafts(&self) {
        if let Some(session) = self.session.as_ref() {
            let result = self
                .draft_writer
                .snapshot(
                    &session.user.id,
                    self.drafts.clone(),
                    self.embed_drafts.clone(),
                    self.outbox.clone(),
                )
                .and_then(|request| self.draft_writer.commit(request));
            if let Err(error) = result {
                eprintln!("[Postline] Could not save message drafts: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft_file(text: &str, pending: bool) -> DraftFile {
        DraftFile {
            drafts: HashMap::from([(
                "channel".into(),
                DraftEntry {
                    text: text.into(),
                    reply_to: Some(42),
                    media: Vec::new(),
                },
            )]),
            embeds: HashMap::new(),
            outbox: if pending {
                HashMap::from([(
                    "channel".into(),
                    vec![Outgoing {
                        nonce: "persisted_nonce".into(),
                        content: "sent payload".into(),
                        ..Default::default()
                    }],
                )])
            } else {
                HashMap::new()
            },
        }
    }

    #[test]
    fn delayed_autosave_cannot_erase_a_newer_persisted_send() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        let writer = std::sync::Arc::new(DraftWriter::default());
        let older = writer.ticket(path.clone(), draft_file("old", false));
        let newer = writer.ticket(path.clone(), draft_file("new", true));
        let release = std::sync::Arc::new(std::sync::Barrier::new(2));
        let worker = {
            let writer = writer.clone();
            let release = release.clone();
            std::thread::spawn(move || {
                release.wait();
                writer.commit(older).unwrap();
            })
        };
        writer.commit(newer).unwrap();
        release.wait();
        worker.join().unwrap();
        let restored: DraftFile = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(restored.drafts["channel"].text, "new");
        assert_eq!(restored.outbox["channel"][0].nonce, "persisted_nonce");
    }

    #[test]
    fn delayed_send_snapshot_cannot_resurrect_an_acknowledged_message() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        let writer = DraftWriter::default();
        let pending = writer.ticket(path.clone(), draft_file("", true));
        let confirmed = writer.ticket(path.clone(), draft_file("next draft", false));
        writer.commit(confirmed).unwrap();
        writer.commit(pending).unwrap();
        let restored: DraftFile = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(restored.outbox.is_empty());
        assert_eq!(restored.drafts["channel"].text, "next draft");
    }

    #[test]
    fn commit_revisions_are_isolated_between_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.json");
        let second = dir.path().join("second.json");
        let writer = DraftWriter::default();
        let a = writer.ticket(first.clone(), draft_file("first account", true));
        let b = writer.ticket(second.clone(), draft_file("second account", false));
        writer.commit(b).unwrap();
        writer.commit(a).unwrap();
        let first: DraftFile = serde_json::from_slice(&fs::read(first).unwrap()).unwrap();
        let second: DraftFile = serde_json::from_slice(&fs::read(second).unwrap()).unwrap();
        assert_eq!(first.drafts["channel"].text, "first account");
        assert_eq!(second.drafts["channel"].text, "second account");
    }

    #[test]
    fn every_send_gets_a_distinct_nonce() {
        let mut used = std::collections::HashSet::new();
        for _ in 0..1000 {
            let nonce = next_nonce();
            assert!(nonce.len() >= 8 && nonce.len() <= 128);
            assert!(nonce
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'));
            assert!(used.insert(nonce));
        }
    }

    #[test]
    fn failed_send_preserves_original_payload() {
        let outgoing = Outgoing {
            nonce: next_nonce(),
            content: "hello".into(),
            media: vec![postline_core::Media {
                url: "/uploads/file.bin".into(),
                original_name: "写真.txt".into(),
                mime: "application/octet-stream".into(),
                size: 5,
                ..Default::default()
            }],
            embeds: Vec::new(),
            reply_to: Some(42),
            sending: false,
            error: Some("timeout".into()),
        };
        let encoded = serde_json::to_string(&outgoing).unwrap();
        let restored: Outgoing = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored.nonce, outgoing.nonce);
        assert_eq!(restored.reply_to, Some(42));
        assert_eq!(restored.content, "hello");
        assert_eq!(restored.media, outgoing.media);
    }
}
