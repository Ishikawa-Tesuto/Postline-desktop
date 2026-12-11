//! A bounded snapshot of the last saved workspace. The keyring and server
//! still verify the session before cached content is attached.
use std::{fs, io::{Read, Write}, path::PathBuf};

use postline_core::{Api, Channel, History, Server, Session};
use serde::{Deserialize, Serialize};

use super::home::HomeSnapshot;

const VERSION: u32 = 1;
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MESSAGES: usize = 100;

#[derive(Serialize, Deserialize)]
pub(super) struct Snapshot {
    version: u32,
    api: String,
    account: String,
    session: String,
    pub(super) home: Option<HomeSnapshot>,
    pub(super) chat: Option<Chat>,
    #[serde(default)]
    pub(super) servers: Vec<Server>,
    #[serde(default)]
    pub(super) channel_names: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Chat {
    pub(super) channel_id: String,
    #[serde(default)]
    pub(super) channel_name: String,
    pub(super) history: History,
}

impl Chat {
    pub(super) fn latest(channel_id: String, channel_name: String, messages: &[postline_core::Message], has_older: bool) -> Self {
        let start = messages.len().saturating_sub(MAX_MESSAGES);
        let history = History { items: messages[start..].to_vec(), has_more: has_older || start > 0 };
        Self { channel_id, channel_name, history }
    }
}

fn path() -> Option<PathBuf> {
    Some(dirs::data_local_dir()?.join("postline").join("startup-cache.json"))
}

fn read() -> Option<Snapshot> {
    let file = fs::File::open(path()?).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES { return None; }
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn load(api: &Api, session: &Session) -> Option<Snapshot> {
    validated(read()?, &api.credential_key(), &session.user.id, &session.details.id)
}

pub(super) fn preview(api: &Api, account: &str) -> Option<Snapshot> {
    let snapshot = read()?;
    let session = snapshot.session.clone();
    validated(snapshot, &api.credential_key(), account, &session)
}

fn validated(mut snapshot: Snapshot, api: &str, account: &str, session: &str) -> Option<Snapshot> {
    if snapshot.version != VERSION || snapshot.api != api
        || snapshot.account != account || snapshot.session != session
    {
        return None;
    }
    if snapshot.chat.as_ref().is_some_and(|chat| {
        chat.history.items.len() > MAX_MESSAGES || chat.history.items.iter()
            .any(|message| message.channel_id != chat.channel_id)
    }) {
        snapshot.chat = None;
    }
    Some(snapshot)
}

pub(super) fn save(
    api: &Api, session: &Session, home: Option<HomeSnapshot>, chat: Option<Chat>,
    servers: &[Server], channels: &[Channel], active_channel: Option<&str>,
) -> anyhow::Result<()> {
    let Some(path) = path() else { return Ok(()); };
    let parent = path.parent().expect("cache path has a parent");
    let chat = chat.or_else(|| {
        let channel = active_channel?;
        load(api, session)?.chat.filter(|cached| cached.channel_id == channel)
    });
    let mut snapshot = Snapshot {
        version: VERSION, api: api.credential_key(), account: session.user.id.clone(),
        session: session.details.id.clone(), home, chat, servers: servers.to_vec(),
        channel_names: channels.iter().take(24).map(|channel| channel.name.clone()).collect(),
    };
    fs::create_dir_all(parent)?;
    let mut bytes = serde_json::to_vec(&snapshot)?;
    if bytes.len() as u64 > MAX_BYTES && snapshot.home.take().is_some() {
        bytes = serde_json::to_vec(&snapshot)?;
    }
    if bytes.len() as u64 > MAX_BYTES {
        forget(api, &session.user.id);
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&bytes)?;
    file.persist(path)?;
    Ok(())
}

pub(crate) fn forget(api: &Api, account: &str) {
    if read().is_some_and(|snapshot| snapshot.account == account && snapshot.api == api.credential_key()) {
        if let Some(path) = path() {
            if let Err(error) = fs::remove_file(path) {
                eprintln!("Postline startup cache: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trips_large_message_ids_and_is_scoped_to_the_session() {
        let message = serde_json::from_value(serde_json::json!({
            "id": "9007199254740993", "channelId": "chat", "authorId": "user",
            "content": "cached", "kind": "text",
        })).unwrap();
        let bytes = serde_json::to_vec(&Snapshot {
            version: VERSION,
            api: "api".into(),
            account: "user".into(),
            session: "session".into(),
            home: None,
            chat: Some(Chat::latest("chat".into(), "Chat".into(), &[message], false)),
            servers: Vec::new(),
            channel_names: Vec::new(),
        }).unwrap();
        let decode = || serde_json::from_slice(&bytes).unwrap();
        assert!(validated(decode(), "other-api", "user", "session").is_none());
        assert!(validated(decode(), "api", "other-user", "session").is_none());
        assert!(validated(decode(), "api", "user", "revoked").is_none());
        let chat = validated(decode(), "api", "user", "session").unwrap().chat.unwrap();
        assert_eq!(chat.history.items[0].id, 9_007_199_254_740_993);
        assert_eq!(chat.history.items[0].content, "cached");
    }
}
