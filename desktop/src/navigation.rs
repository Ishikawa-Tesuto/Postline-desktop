//! Account-scoped UI navigation snapshots. Includes short excerpts of explicitly saved messages.
//! Saved at account switches and when a native window closes; the UI never
//! writes to disk during an animation or individual scroll event.
use std::{collections::HashMap, fs, io::Write, path::{Path, PathBuf}};

use anyhow::{Context, Result};
use postline_core::Api;
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
const MAX_ACCOUNTS: usize = 16;
const MAX_BOOKMARKS: usize = 64;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "position", rename_all = "snake_case")]
pub(crate) enum Bookmark {
    Bottom,
    Message { id: u64, offset_px: f32 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ConversationTab {
    pub server_id: Option<String>,
    pub channel_id: String,
    pub label: String,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SavedMessage {
    pub conversation: ConversationTab,
    pub id: u64,
    #[serde(default)]
    pub preview: Option<SavedMessagePreview>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct SavedMessagePreview {
    pub author: String,
    pub text: String,
    pub timestamp: Option<u64>,
    pub attachment: bool,
    pub sticker: bool,
    pub embed: bool,
}

pub(crate) const MAX_TABS: usize = 8;
pub(crate) const MAX_SAVED_MESSAGES: usize = 200;

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Navigation {
    pub server_id: Option<String>,
    pub channel_id: Option<String>,
    pub exact_channel: bool,
    pub friends: bool,
    /// None means that settings were closed when the account was left.
    pub settings_tab: Option<String>,
    pub bookmarks: HashMap<String, Bookmark>,
    pub conversation_tabs: Vec<ConversationTab>,
    pub primary_tab: Option<ConversationTab>,
    pub active_tab: usize,
    pub saved_channels: Vec<ConversationTab>,
    pub saved_messages: Vec<SavedMessage>,
}

impl Navigation {
    fn normalize(&mut self) {
        let valid = |tab: &ConversationTab| tab.channel_id.len() <= 256
            && tab.label.len() <= 1024 && tab.server_id.as_ref().is_none_or(|id| id.len() <= 256);
        self.conversation_tabs.retain(valid);
        self.conversation_tabs.truncate(MAX_TABS);
        if self.active_tab > self.conversation_tabs.len() { self.active_tab = 0; }
        if self.primary_tab.as_ref().is_some_and(|tab| !valid(tab)) { self.primary_tab = None; }
        self.saved_channels.retain(|tab| valid(tab) && !tab.channel_id.is_empty());
        self.saved_channels.truncate(MAX_SAVED_MESSAGES);
        self.saved_messages.retain(|message| message.id > 0 && !message.conversation.channel_id.is_empty() && valid(&message.conversation));
        self.saved_messages.truncate(MAX_SAVED_MESSAGES);
        for preview in self.saved_messages.iter_mut().filter_map(|saved| saved.preview.as_mut()) {
            preview.author = preview.author.chars().take(80).collect();
            preview.text = preview.text.chars().take(240).collect();
        }
        // Treat a compromised or malformed local JSON as untrusted input.
        if self.server_id.as_ref().is_some_and(|id| id.len() > 256) { self.server_id = None; }
        if self.channel_id.as_ref().is_some_and(|id| id.len() > 256) { self.channel_id = None; }
        if self.settings_tab.as_ref().is_some_and(|id| id.len() > 40) { self.settings_tab = None; }
        self.bookmarks.retain(|channel, bookmark| {
            if channel.len() > 256 { return false; }
            match bookmark {
                Bookmark::Bottom => true,
                Bookmark::Message { id, offset_px } => {
                    *id > 0 && offset_px.is_finite() && offset_px.abs() <= 100_000.0
                }
            }
        });
        if self.bookmarks.len() > MAX_BOOKMARKS {
            // Never truncate the current conversation's bookmark first.
            let current = self.channel_id.as_deref();
            let keys: Vec<_> = self.bookmarks.keys().filter(|key| Some(key.as_str()) != current)
                .take(self.bookmarks.len() - MAX_BOOKMARKS).cloned().collect();
            for key in keys { self.bookmarks.remove(&key); }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry { api: String, user_id: String, state: Navigation }

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Registry { version: u32, entries: Vec<Entry> }

fn path() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Cannot locate Postline local data directory")?
        .join("postline").join("navigation.json"))
}

fn load_at(path: &Path) -> Result<Registry> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Registry::default()),
        Err(error) => return Err(error).context("Cannot read Postline navigation snapshots"),
    };
    let registry: Registry = serde_json::from_slice(&bytes)
        .context("Postline navigation snapshots are damaged; leaving them unchanged")?;
    anyhow::ensure!(registry.version == VERSION, "Unsupported Postline navigation version");
    Ok(registry)
}

fn save_at(path: &Path, registry: &Registry) -> Result<()> {
    let parent = path.parent().context("Invalid Postline navigation file path")?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut staged, registry)?;
    staged.write_all(b"\n")?;
    staged.flush()?;
    staged.as_file_mut().sync_all()?;
    staged.persist(path).context("Cannot save Postline navigation snapshots")?;
    Ok(())
}

pub(crate) fn load(api: &Api, user_id: &str) -> Result<Option<Navigation>> {
    let registry = load_at(&path()?)?;
    Ok(registry.entries.iter().find(|entry| {
        entry.api == api.credential_key() && entry.user_id == user_id
    }).map(|entry| {
        let mut state = entry.state.clone();
        state.normalize();
        state
    }))
}

pub(crate) fn save(api: &Api, user_id: &str, mut state: Navigation) -> Result<()> {
    state.normalize();
    let path = path()?;
    let mut registry = load_at(&path)?;
    registry.entries.retain(|entry| !(entry.api == api.credential_key() && entry.user_id == user_id));
    registry.entries.push(Entry { api: api.credential_key(), user_id: user_id.to_owned(), state });
    if registry.entries.len() > MAX_ACCOUNTS {
        registry.entries.drain(..registry.entries.len() - MAX_ACCOUNTS);
    }
    registry.version = VERSION;
    save_at(&path, &registry)
}

pub(crate) fn forget(api: &Api, user_id: &str) -> Result<()> {
    crate::workspace::startup_cache::forget(api, user_id);
    let path = path()?;
    let mut registry = load_at(&path)?;
    registry.entries.retain(|entry| !(entry.api == api.credential_key() && entry.user_id == user_id));
    registry.version = VERSION;
    save_at(&path, &registry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use postline_core::Config;

    fn api() -> Api { Api::new(Config::from_env().unwrap()).unwrap() }

    #[test]
    fn account_snapshots_are_independent_and_not_secret_bearing() {
        let api = api();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigation.json");
        let mut registry = Registry::default();
        registry.version = VERSION;
        let tab = ConversationTab { server_id: Some("server-a".into()), channel_id: "chat-a".into(), label: "General".into(), pinned: false };
        let saved = SavedMessage { conversation: tab.clone(), id: 12,
            preview: Some(SavedMessagePreview { text: "Saved excerpt".into(), ..Default::default() }) };
        registry.entries.push(Entry { api: api.credential_key(), user_id: "a".into(), state: Navigation {
            channel_id: Some("chat-a".into()),
            conversation_tabs: vec![ConversationTab { pinned: true, ..tab.clone() }],
            primary_tab: Some(tab.clone()),
            active_tab: 1,
            saved_channels: vec![tab.clone()],
            saved_messages: vec![saved.clone()],
            ..Default::default()
        }});
        registry.entries.push(Entry { api: api.credential_key(), user_id: "b".into(), state: Navigation {
            channel_id: Some("chat-b".into()), ..Default::default()
        }});
        save_at(&path, &registry).unwrap();
        let restored = load_at(&path).unwrap();
        assert_eq!(restored.entries[0].state.channel_id.as_deref(), Some("chat-a"));
        assert_eq!(restored.entries[1].state.channel_id.as_deref(), Some("chat-b"));
        assert_eq!(restored.entries[0].state.conversation_tabs, vec![ConversationTab { pinned: true, ..tab.clone() }]);
        assert_eq!(restored.entries[0].state.active_tab, 1);
        assert_eq!(restored.entries[0].state.primary_tab, Some(tab.clone()));
        assert_eq!(restored.entries[0].state.saved_channels, vec![tab]);
        assert_eq!(restored.entries[0].state.saved_messages, vec![saved]);
        assert!(restored.entries[1].state.conversation_tabs.is_empty());
        assert!(restored.entries[1].state.saved_messages.is_empty());
        assert!(restored.entries[1].state.saved_channels.is_empty());
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("refresh_token"));
    }

    #[test]
    fn invalid_positions_are_discarded_and_missing_files_are_safe() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_at(&dir.path().join("missing.json")).unwrap().entries.is_empty());
        let mut state = Navigation::default();
        state.bookmarks.insert("bad".into(), Bookmark::Message { id: 4, offset_px: f32::NAN });
        state.bookmarks.insert("good".into(), Bookmark::Bottom);
        state.normalize();
        assert!(!state.bookmarks.contains_key("bad"));
        assert!(state.bookmarks.contains_key("good"));
    }

    #[test]
    fn corrupt_registry_cannot_be_overwritten_silently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigation.json");
        fs::write(&path, b"not valid json").unwrap();
        assert!(load_at(&path).is_err());
    }
}
