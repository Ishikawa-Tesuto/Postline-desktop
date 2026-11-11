//! Local multi-account directory. It contains *metadata only*.
//!
//! Every refresh token belongs in the OS credential store under an API- and
//! user-scoped key. Do not serialize Session or a token into this module's JSON.
use std::{fs, io::Write, path::{Path, PathBuf}};

use anyhow::{Context, Result};
use postline_core::{Api, User};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AccountRecord {
    pub api: String,
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub discriminator: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Registry {
    version: u32,
    accounts: Vec<AccountRecord>,
    selected: Option<(String, String)>,
}

impl AccountRecord {
    pub(crate) fn tag(&self) -> String {
        match self.discriminator.as_deref().filter(|part| !part.is_empty()) {
            Some(tag) => format!("{}#{tag}", self.username),
            None => self.username.clone(),
        }
    }
}

impl Registry {
    fn selected_for(&self, api: &Api) -> Option<AccountRecord> {
        let key = api.credential_key();
        let (origin, user_id) = self.selected.as_ref()?;
        if origin != &key { return None; }
        self.accounts.iter().find(|record| {
            record.api == key && &record.user_id == user_id
        }).cloned()
    }

    fn remember(&mut self, api: &Api, user: &User) {
        let key = api.credential_key();
        let discriminator = self.accounts.iter()
            .find(|entry| entry.api == key && entry.user_id == user.id)
            .and_then(|entry| entry.discriminator.clone());
        let record = AccountRecord {
            api: key.clone(),
            user_id: user.id.clone(),
            username: user.username.clone(),
            display_name: user.label().to_owned(),
            avatar_url: user.avatar_url.clone(),
            discriminator,
        };
        self.accounts.retain(|existing| existing.api != key || existing.user_id != user.id);
        self.accounts.push(record);
        self.selected = Some((key, user.id.clone()));
    }

    fn list_for(&self, api: &Api) -> Vec<AccountRecord> {
        let key = api.credential_key();
        self.accounts.iter().filter(|record| record.api == key).cloned().collect()
    }

    fn choose(&mut self, api: &Api, user_id: &str) -> Result<()> {
        let key = api.credential_key();
        anyhow::ensure!(
            self.accounts.iter().any(|entry| entry.api == key && entry.user_id == user_id),
            "This Postline account is not registered on this API"
        );
        self.selected = Some((key, user_id.to_owned()));
        Ok(())
    }

    fn update_discriminator(&mut self, api: &Api, user_id: &str, discriminator: &str) {
        let key = api.credential_key();
        if let Some(record) = self.accounts.iter_mut()
            .find(|entry| entry.api == key && entry.user_id == user_id)
        {
            record.discriminator = (!discriminator.is_empty()).then(|| discriminator.to_owned());
        }
    }

    fn forget(&mut self, api: &Api, user_id: &str) {
        let key = api.credential_key();
        self.accounts.retain(|entry| entry.api != key || entry.user_id != user_id);
        if self.selected.as_ref().is_some_and(|selected| selected.0 == key && selected.1 == user_id) {
            self.selected = self.accounts.iter().rev()
                .find(|entry| entry.api == key)
                .map(|entry| (entry.api.clone(), entry.user_id.clone()));
        }
    }
}

/// Keyring naming is stable, unambiguous and safe for arbitrary server user IDs.
/// The legacy per-server key is retained only for the one-time migration.
pub(crate) fn credential_key(api: &Api, user_id: &str) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(user_id.len() * 2);
    for byte in user_id.as_bytes() {
        let _ = write!(hex, "{byte:02x}");
    }
    format!("{} · account:{hex}", api.credential_key())
}

fn path() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Cannot locate the Postline data directory")?
        .join("postline").join("accounts.json"))
}

fn load_at(path: &Path) -> Result<Registry> {
    let content = match fs::read(path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Registry::default()),
        Err(error) => return Err(error).context("Cannot read Postline account directory"),
    };
    let registry: Registry = serde_json::from_slice(&content)
        .context("Postline account directory is damaged; it was not overwritten")?;
    if registry.version != VERSION {
        anyhow::bail!("Unsupported Postline account directory version: {}", registry.version);
    }
    Ok(registry)
}

fn save_at(path: &Path, data: &Registry) -> Result<()> {
    let parent = path.parent().context("Invalid Postline account directory path")?;
    fs::create_dir_all(parent).context("Cannot create Postline account directory")?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    // NamedTempFile starts out private, even if the user's umask is permissive.
    serde_json::to_writer_pretty(&mut staged, data)?;
    staged.write_all(b"\n")?;
    staged.flush()?;
    staged.as_file_mut().sync_all()?;
    staged.persist(path).context("Cannot publish Postline account directory")?;
    Ok(())
}

fn edit(mut edit: impl FnMut(&mut Registry)) -> Result<()> {
    let path = path()?;
    let mut registry = load_at(&path)?;
    edit(&mut registry);
    registry.version = VERSION;
    save_at(&path, &registry)
}

pub(crate) fn selected(api: &Api) -> Result<Option<AccountRecord>> {
    Ok(load_at(&path()?)?.selected_for(api))
}

pub(crate) fn list(api: &Api) -> Result<Vec<AccountRecord>> {
    Ok(load_at(&path()?)?.list_for(api))
}

pub(crate) fn choose(api: &Api, user_id: &str) -> Result<()> {
    let path = path()?;
    let mut registry = load_at(&path)?;
    registry.choose(api, user_id)?;
    registry.version = VERSION;
    save_at(&path, &registry)
}

pub(crate) fn remember(api: &Api, user: &User) -> Result<()> {
    edit(|registry| registry.remember(api, user))
}

pub(crate) fn remember_discriminator(api: &Api, user_id: &str, tag: &str) -> Result<()> {
    edit(|registry| registry.update_discriminator(api, user_id, tag))
}

pub(crate) fn forget(api: &Api, user_id: &str) -> Result<()> {
    edit(|registry| registry.forget(api, user_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use postline_core::Config;

    fn api() -> Api { Api::new(Config::from_env().unwrap()).unwrap() }

    fn user(id: &str) -> User {
        User { id: id.into(), username: format!("user{id}"), global_name: None, avatar_url: None }
    }

    #[test]
    fn keys_are_distinct_and_do_not_embed_arbitrary_id_text() {
        let api = api();
        assert_ne!(credential_key(&api, "a"), credential_key(&api, "b"));
        assert_ne!(credential_key(&api, "ab"), credential_key(&api, "a/b"));
        assert!(!credential_key(&api, "a/b").contains("a/b"));
        assert_ne!(credential_key(&api, "a"), api.credential_key());
    }

    #[test]
    fn remembers_multiple_accounts_without_exposing_secrets() {
        let api = api();
        let mut data = Registry::default();
        data.remember(&api, &user("first"));
        data.remember(&api, &user("second"));
        assert_eq!(data.accounts.len(), 2);
        assert_eq!(data.selected_for(&api).unwrap().user_id, "second");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        data.version = VERSION;
        save_at(&path, &data).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("refresh_token"));
        let mut restored = load_at(&path).unwrap();
        restored.forget(&api, "second");
        assert_eq!(restored.selected_for(&api).unwrap().user_id, "first");
        assert_eq!(restored.accounts.len(), 1);
    }

    #[test]
    fn choice_does_not_delete_other_accounts_or_modify_credentials() {
        let api = api();
        let mut data = Registry::default();
        data.remember(&api, &user("first"));
        data.remember(&api, &user("second"));
        assert_eq!(data.list_for(&api).len(), 2);
        data.choose(&api, "first").unwrap();
        assert_eq!(data.selected_for(&api).unwrap().user_id, "first");
        assert_eq!(data.accounts.len(), 2);
        assert!(data.choose(&api, "not-saved").is_err());
        assert_eq!(data.selected_for(&api).unwrap().user_id, "first");
    }

    #[test]
    fn tag_uses_actual_discriminator_when_available() {
        let api = api();
        let mut data = Registry::default();
        data.remember(&api, &user("a"));
        assert_eq!(data.accounts[0].tag(), "usera");
        data.update_discriminator(&api, "a", "55dd");
        assert_eq!(data.accounts[0].tag(), "usera#55dd");
        data.remember(&api, &user("a"));
        assert_eq!(data.accounts[0].tag(), "usera#55dd");
    }

    #[test]
    fn old_account_entries_still_deserialize_without_tags() {
        let entry: AccountRecord = serde_json::from_value(serde_json::json!({
            "api": "example", "user_id": "a", "username": "Tesuto",
            "display_name": "Tesuto", "avatar_url": null
        })).unwrap();
        assert_eq!(entry.discriminator, None);
        assert_eq!(entry.tag(), "Tesuto");
    }

    #[test]
    fn corrupt_registry_is_not_silently_erased() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        fs::write(&path, b"broken").unwrap();
        assert!(load_at(&path).is_err());
    }
}
