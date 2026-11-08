//! Local, per-account composer drafts. Keep them off the UI thread while typing.
//! No auth tokens or account secrets are stored in this file.
use std::{collections::HashMap, fs, io::Write, path::PathBuf, time::{Duration, SystemTime, UNIX_EPOCH}, sync::atomic::{AtomicU64, Ordering}};
use crate::locale::tr;
use gpui::{Context, Focusable, Window};
use postline_core::Embed;
use serde::{Deserialize, Serialize};

use super::Workspace;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct DraftEntry {
    pub text: String,
    pub reply_to: Option<u64>,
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
    pub sending: bool,
    pub error: Option<String>,
}

impl Default for Outgoing {
    fn default() -> Self {
        Self { nonce: String::new(), content: String::new(), embeds: Vec::new(),
            reply_to: None, sending: false, error: None }
    }
}

static NEXT_NONCE: AtomicU64 = AtomicU64::new(0);

pub(super) fn next_nonce() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)
        .unwrap_or_default().as_nanos();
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
    if !user_id.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
        return None;
    }
    Some(dirs::data_local_dir()?.join("postline").join("drafts").join(format!("{user_id}.json")))
}

fn read_file(user_id: &str) -> DraftFile {
    let Some(path) = draft_path(user_id) else { return DraftFile::default(); };
    fs::read(path).ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn write_file(user_id: &str, drafts: HashMap<String, DraftEntry>, embeds: HashMap<String, Vec<Embed>>, outbox: HashMap<String, Vec<Outgoing>>) -> std::io::Result<()> {
    let path = draft_path(user_id).ok_or_else(|| std::io::Error::other("invalid draft path"))?;
    let folder = path.parent().ok_or_else(|| std::io::Error::other("invalid draft folder"))?;
    fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut temp, &DraftFile { drafts, embeds, outbox }).map_err(std::io::Error::other)?;
    temp.flush()?;
    temp.persist(&path).map_err(|err| err.error)?;
    Ok(())
}

impl Workspace {
    pub(super) fn load_account_drafts(&mut self) {
        let Some(user_id) = self.session.as_ref().map(|session| session.user.id.as_str()) else { return; };
        let file = read_file(user_id);
        self.drafts = file.drafts;
        self.embed_drafts = file.embeds;
        self.outbox = file.outbox;
        // A crash or shutdown leaves an uncertain delivery, not a new message.
        for items in self.outbox.values_mut() {
            for item in items.iter_mut() {
                item.sending = false;
                item.error = Some(tr("Статус отправки неизвестен. Повторите безопасно.",
                    "Delivery is unknown. You can retry safely.").into());
            }
        }
        self.draft_revision = 0;
    }

    /// Record text for the currently selected conversation, but never record the
    /// editing input in place of the normal composer draft.
    pub(super) fn capture_composer_draft(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.channel.as_ref() else { return; };
        let value = self.draft.read(cx).value().to_string();
        let entry = self.drafts.entry(channel.id.clone()).or_default();
        if entry.text == value { return; }
        entry.text = value;
        self.schedule_draft_save(cx);
    }

    pub(super) fn restore_composer_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel) = self.channel.as_ref() else { return; };
        let text = self.drafts.get(&channel.id).map(|entry| entry.text.clone()).unwrap_or_default();
        self.draft.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
    }

    pub(super) fn reply_to_message(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(channel_id) = self.channel.as_ref().map(|channel| channel.id.clone()) else { return; };
        if self.editing.is_some() { self.finish_edit(window, cx); }
        self.drafts.entry(channel_id).or_default().reply_to = Some(id);
        self.schedule_draft_save(cx);
        self.draft.focus_handle(cx).focus(window);
        cx.notify();
    }

    pub(super) fn cancel_reply(&mut self, cx: &mut Context<Self>) {
        if let Some(channel) = self.channel.as_ref() {
            if let Some(entry) = self.drafts.get_mut(&channel.id) {
                entry.reply_to = None;
                self.schedule_draft_save(cx);
                cx.notify();
            }
        }
    }

    pub(super) fn reply_target(&self) -> Option<u64> {
        self.channel.as_ref().and_then(|channel| self.drafts.get(&channel.id)).and_then(|entry| entry.reply_to)
    }

    /// Coalesce rapid input events; file writes run on a Tokio blocking thread.
    pub(super) fn schedule_draft_save(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else { return; };
        self.draft_revision = self.draft_revision.wrapping_add(1);
        let revision = self.draft_revision;
        let account_revision = self.account_revision;
        let user_id = session.user.id.clone();
        let runtime = self.runtime.clone();
        let timeout = cx.background_executor().timer(Duration::from_millis(650));
        cx.spawn(async move |view, cx| {
            timeout.await;
            let snapshot = view.update(cx, |view, _| {
                if view.account_revision != account_revision || view.draft_revision != revision { return None; }
                Some((view.drafts.clone(), view.embed_drafts.clone(), view.outbox.clone()))
            }).ok().flatten();
            if let Some((drafts, embeds, outbox)) = snapshot {
                let _ = runtime.spawn_blocking(move || {
                    if let Err(error) = write_file(&user_id, drafts, embeds, outbox) {
                        eprintln!("[Postline] Could not save message drafts: {error}");
                    }
                }).await;
            }
        }).detach();
    }

    pub(super) fn flush_drafts(&self) {
        if let Some(session) = self.session.as_ref() {
            if let Err(error) = write_file(&session.user.id, self.drafts.clone(), self.embed_drafts.clone(), self.outbox.clone()) {
                eprintln!("[Postline] Could not save message drafts: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_send_gets_a_distinct_nonce() {
        let mut used = std::collections::HashSet::new();
        for _ in 0..1000 {
            let nonce = next_nonce();
            assert!(nonce.len() >= 8 && nonce.len() <= 128);
            assert!(nonce.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'));
            assert!(used.insert(nonce));
        }
    }

    #[test]
    fn failed_send_preserves_original_payload() {
        let outgoing = Outgoing { nonce: next_nonce(), content: "hello".into(),
            embeds: Vec::new(), reply_to: Some(42), sending: false, error: Some("timeout".into()) };
        let encoded = serde_json::to_string(&outgoing).unwrap();
        let restored: Outgoing = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored.nonce, outgoing.nonce);
        assert_eq!(restored.reply_to, Some(42));
        assert_eq!(restored.content, "hello");
    }
}
