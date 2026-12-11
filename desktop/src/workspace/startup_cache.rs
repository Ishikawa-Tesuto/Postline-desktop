//! A bounded snapshot of the last saved workspace. The keyring and server
//! still verify the session before cached content is attached.
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
};

use postline_core::{Api, Category, Channel, History, Member, Server, Session, User};
use serde::{Deserialize, Serialize};

use super::home::HomeSnapshot;

const VERSION: u32 = 1;
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MESSAGES: usize = 100;

#[derive(Clone, Serialize, Deserialize)]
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
    #[serde(default)]
    pub(super) user: Option<User>,
    #[serde(default)]
    pub(super) layout: Option<Layout>,
    #[serde(default)]
    pub(super) art: Vec<Art>,
}

impl Snapshot {
    pub(super) fn belongs_to(&self, session: &Session) -> bool {
        self.account == session.user.id && self.session == session.details.id
    }

    pub(super) fn chat_for(&self, channel: Option<&str>) -> Option<&Chat> {
        self.chat
            .as_ref()
            .filter(|chat| Some(chat.channel_id.as_str()) == channel)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Layout {
    pub(super) server_id: String,
    pub(super) channels: Vec<Channel>,
    pub(super) categories: Vec<Category>,
    pub(super) members: Option<Vec<Member>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ArtKind {
    Banner,
    Icon,
    Portrait,
    Attachment,
    Spoiler,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Art {
    pub(super) kind: ArtKind,
    pub(super) source: String,
    png: Vec<u8>,
    pub(super) original_size: Option<(u32, u32)>,
}

impl Art {
    pub(super) fn capture(
        kind: ArtKind,
        source: &str,
        render: &gpui::RenderImage,
        original_size: Option<(u32, u32)>,
    ) -> Option<Self> {
        if source.is_empty() || source.len() > 2048 {
            return None;
        }
        let bytes = render.as_bytes(0)?;
        let size = render.size(0);
        let mut frame =
            image::RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, bytes.to_vec())?;
        for pixel in frame.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let (width, height) = match kind {
            ArtKind::Banner => (512, 220),
            ArtKind::Icon | ArtKind::Portrait => (64, 64),
            ArtKind::Attachment | ArtKind::Spoiler => (360, 240),
        };
        let frame = image::DynamicImage::ImageRgba8(frame);
        let thumbnail = if frame.width() > width || frame.height() > height {
            frame.thumbnail(width, height)
        } else {
            frame
        };
        let mut png = std::io::Cursor::new(Vec::new());
        thumbnail.write_to(&mut png, image::ImageFormat::Png).ok()?;
        let png = png.into_inner();
        (png.len() <= 180_000).then(|| Self {
            kind,
            source: source.into(),
            png,
            original_size,
        })
    }

    pub(super) fn render(&self) -> Option<std::sync::Arc<gpui::RenderImage>> {
        let mut reader = image::ImageReader::with_format(
            std::io::Cursor::new(&self.png),
            image::ImageFormat::Png,
        );
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(512);
        limits.max_image_height = Some(240);
        limits.max_alloc = Some(2 * 1024 * 1024);
        reader.limits(limits);
        let mut frame = reader.decode().ok()?.into_rgba8();
        for pixel in frame.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Some(std::sync::Arc::new(gpui::RenderImage::new(vec![
            image::Frame::new(frame),
        ])))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Chat {
    pub(super) channel_id: String,
    #[serde(default)]
    pub(super) channel_name: String,
    pub(super) history: History,
}

impl Chat {
    pub(super) fn latest(
        channel_id: String,
        channel_name: String,
        messages: &[postline_core::Message],
        has_older: bool,
    ) -> Self {
        let start = messages.len().saturating_sub(MAX_MESSAGES);
        let history = History {
            items: messages[start..].to_vec(),
            has_more: has_older || start > 0,
        };
        Self {
            channel_id,
            channel_name,
            history,
        }
    }
}

fn path() -> Option<PathBuf> {
    Some(
        dirs::data_local_dir()?
            .join("postline")
            .join("startup-cache.json"),
    )
}

fn read() -> Option<Snapshot> {
    let file = fs::File::open(path()?).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn load(api: &Api, session: &Session) -> Option<Snapshot> {
    validated(
        read()?,
        &api.credential_key(),
        &session.user.id,
        &session.details.id,
    )
}

pub(super) fn preview(api: &Api, account: &str) -> Option<Snapshot> {
    let snapshot = read()?;
    let session = snapshot.session.clone();
    validated(snapshot, &api.credential_key(), account, &session)
}

fn validated(mut snapshot: Snapshot, api: &str, account: &str, session: &str) -> Option<Snapshot> {
    if snapshot.version != VERSION
        || snapshot.api != api
        || snapshot.account != account
        || snapshot.session != session
    {
        return None;
    }
    if snapshot.chat.as_ref().is_some_and(|chat| {
        chat.history.items.len() > MAX_MESSAGES
            || chat
                .history
                .items
                .iter()
                .any(|message| message.channel_id != chat.channel_id)
    }) {
        snapshot.chat = None;
    }
    if snapshot
        .user
        .as_ref()
        .is_some_and(|user| user.id != account)
    {
        return None;
    }
    if snapshot.layout.as_ref().is_some_and(|layout| {
        !snapshot
            .servers
            .iter()
            .any(|server| server.id == layout.server_id)
            || layout.channels.iter().any(|channel| {
                channel
                    .server_id
                    .as_ref()
                    .is_some_and(|server| server != &layout.server_id)
            })
    }) {
        snapshot.layout = None;
    }
    Some(snapshot)
}

#[derive(Default)]
pub(super) struct Writer(std::sync::Mutex<u64>);

impl Writer {
    pub(super) fn next(&self) -> u64 {
        let mut generation = self.0.lock().unwrap();
        *generation = generation.wrapping_add(1);
        *generation
    }
}

pub(super) struct ArtSource {
    pub(super) kind: ArtKind,
    pub(super) source: String,
    pub(super) image: std::sync::Arc<gpui::RenderImage>,
    pub(super) original_size: Option<(u32, u32)>,
}

pub(super) struct Checkpoint {
    pub(super) api: Api,
    pub(super) session: Session,
    pub(super) home: Option<HomeSnapshot>,
    pub(super) chat: Option<Chat>,
    pub(super) servers: Vec<Server>,
    pub(super) active_channel: Option<String>,
    pub(super) layout: Option<Layout>,
    pub(super) art: Vec<ArtSource>,
}

pub(super) fn save(writer: &Writer, revision: u64, checkpoint: Checkpoint) -> anyhow::Result<()> {
    let Checkpoint {
        api,
        session,
        home,
        chat,
        servers,
        active_channel,
        layout,
        art,
    } = checkpoint;
    let Some(path) = path() else {
        return Ok(());
    };
    let parent = path.parent().expect("cache path has a parent");
    let chat = chat.or_else(|| {
        let channel = active_channel.as_deref()?;
        load(&api, &session)?
            .chat
            .filter(|cached| cached.channel_id == channel)
    });
    let mut snapshot = Snapshot {
        version: VERSION,
        api: api.credential_key(),
        account: session.user.id.clone(),
        session: session.details.id.clone(),
        home,
        chat,
        servers,
        channel_names: layout
            .iter()
            .flat_map(|layout| &layout.channels)
            .take(24)
            .map(|channel| channel.name.clone())
            .collect(),
        user: Some(session.user.clone()),
        layout,
        art: art
            .into_iter()
            .filter_map(|source| {
                Art::capture(
                    source.kind,
                    &source.source,
                    &source.image,
                    source.original_size,
                )
            })
            .collect(),
    };
    fs::create_dir_all(parent)?;
    let mut bytes = serde_json::to_vec(&snapshot)?;
    while bytes.len() as u64 > MAX_BYTES && snapshot.art.pop().is_some() {
        bytes = serde_json::to_vec(&snapshot)?;
    }
    if bytes.len() as u64 > MAX_BYTES
        && snapshot
            .layout
            .as_mut()
            .is_some_and(|layout| layout.members.take().is_some())
    {
        bytes = serde_json::to_vec(&snapshot)?;
    }
    if bytes.len() as u64 > MAX_BYTES && snapshot.home.take().is_some() {
        bytes = serde_json::to_vec(&snapshot)?;
    }
    if bytes.len() as u64 > MAX_BYTES {
        anyhow::bail!("Startup snapshot exceeds the size limit");
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(&bytes)?;
    let generation = writer.0.lock().unwrap();
    if *generation == revision {
        file.persist(path)?;
        gpui::postline_perf::mark("startup.checkpoint_written");
    }
    Ok(())
}

pub(crate) fn forget(api: &Api, account: &str) {
    if read()
        .is_some_and(|snapshot| snapshot.account == account && snapshot.api == api.credential_key())
    {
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
    fn startup_never_shows_a_different_channels_history() {
        let snapshot: Snapshot = serde_json::from_value(serde_json::json!({
            "version": 1, "api": "api", "account": "user", "session": "session",
            "chat": {
                "channel_id": "system", "channel_name": "System",
                "history": { "items": [], "has_more": false }
            }
        }))
        .unwrap();
        assert!(snapshot.chat_for(Some("general")).is_none());
        assert_eq!(
            snapshot.chat_for(Some("system")).unwrap().channel_name,
            "System"
        );
    }

    #[test]
    fn cached_art_round_trips_pixels_without_swapping_channels() {
        let frame = image::RgbaImage::from_pixel(16, 8, image::Rgba([90, 40, 12, 233]));
        let render = gpui::RenderImage::new(vec![image::Frame::new(frame)]);
        let art = Art::capture(ArtKind::Portrait, "/uploads/avatar", &render, None).unwrap();
        let json = serde_json::to_vec(&art).unwrap();
        let restored: Art = serde_json::from_slice(&json).unwrap();
        assert_eq!(restored.render().unwrap().as_bytes(0), render.as_bytes(0));
    }

    #[test]
    fn snapshot_round_trips_large_message_ids_and_is_scoped_to_the_session() {
        let message = serde_json::from_value(serde_json::json!({
            "id": "9007199254740993", "channelId": "chat", "authorId": "user",
            "content": "cached", "kind": "text",
        }))
        .unwrap();
        let bytes = serde_json::to_vec(&Snapshot {
            version: VERSION,
            api: "api".into(),
            account: "user".into(),
            session: "session".into(),
            home: None,
            chat: Some(Chat::latest(
                "chat".into(),
                "Chat".into(),
                &[message],
                false,
            )),
            servers: Vec::new(),
            channel_names: Vec::new(),
            user: None,
            layout: None,
            art: Vec::new(),
        })
        .unwrap();
        let decode = || serde_json::from_slice(&bytes).unwrap();
        assert!(validated(decode(), "other-api", "user", "session").is_none());
        assert!(validated(decode(), "api", "other-user", "session").is_none());
        assert!(validated(decode(), "api", "user", "revoked").is_none());
        let chat = validated(decode(), "api", "user", "session")
            .unwrap()
            .chat
            .unwrap();
        assert_eq!(chat.history.items[0].id, 9_007_199_254_740_993);
        assert_eq!(chat.history.items[0].content, "cached");
    }
}
