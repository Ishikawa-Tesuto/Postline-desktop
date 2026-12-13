use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use gpui::prelude::*;
use gpui::{
    ClipboardItem, Context, Entity, ObjectFit, PathPromptOptions, RenderImage, div, img, px,
};
use gpui_component::{
    Disableable, Theme,
    input::{Input, InputState},
};
use serde::{Deserialize, Serialize};

use super::{
    Workspace, controls,
    modals::{ModalContent, settings_card},
};
use crate::{
    locale::tr,
    obs_rpc::{
        self, Animation, Data, Group, GroupMode, Image, Participant, Portraits, Server, Style,
    },
};

const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    enabled: bool,
    token: String,
    library: BTreeMap<String, String>,
    selected: [Option<String>; 2],
    sets: BTreeMap<String, ImageSet>,
    active_set: Option<String>,
    set_format: bool,
    groups: BTreeMap<String, Group>,
    global: Style,
    styles: BTreeMap<String, Style>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct ImageSet {
    name: String,
    images: [Option<String>; 2],
}

impl ImageSet {
    fn path(asset: &Option<String>, directory: &Path) -> Option<PathBuf> {
        asset
            .as_ref()
            .filter(|id| valid_id(id))
            .map(|id| directory.join("library").join(id))
    }
}

#[derive(Clone, Copy)]
enum Picture {
    Idle,
    Speaking,
}

impl Picture {
    fn index(self) -> usize {
        match self {
            Self::Idle => 0,
            Self::Speaking => 1,
        }
    }

    fn slot(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Speaking => "speaking",
        }
    }

    fn file(self) -> &'static str {
        match self {
            Self::Idle => "idle.image",
            Self::Speaking => "speaking.image",
        }
    }
}

#[derive(Default)]
pub(super) struct ObsOverlay {
    ready: bool,
    picking: bool,
    preferences: Preferences,
    tab: Tab,
    editing_set: Option<String>,
    thumbnails: BTreeMap<String, ImagePreview>,
    group: Option<String>,
    user: Option<String>,
    fetched: BTreeMap<String, Instant>,
    batch: Option<u64>,
    publishing: bool,
    notice: Option<&'static str>,
    data: Arc<RwLock<Data>>,
    server: Option<Server>,
    error: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Images,
    Motion,
    Groups,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn random_id() -> Result<String> {
    let mut secret = [0u8; 16];
    getrandom::fill(&mut secret).map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(secret.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn directory() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Cannot locate local application data")?
        .join("postline")
        .join("obs-overlay"))
}

fn read_image(path: &Path) -> Result<(Vec<u8>, Image)> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_IMAGE_BYTES, "Image exceeds 8 MiB");
    let image = Image::from_bytes(bytes.clone())?;
    Ok((bytes, image))
}

struct ImagePreview {
    image: Arc<RenderImage>,
    width: u32,
    height: u32,
}

fn set_thumbnail(bytes: &[u8]) -> Option<ImagePreview> {
    let source = image::load_from_memory(bytes).ok()?;
    let (width, height) = (source.width(), source.height());
    let mut thumbnail = source.thumbnail(360, 240).into_rgba8();
    for pixel in thumbnail.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(ImagePreview {
        image: Arc::new(RenderImage::new(vec![image::Frame::new(thumbnail)])),
        width,
        height,
    })
}

fn preview_frame(
    preview: Option<&ImagePreview>,
    height: gpui::Pixels,
    cx: &gpui::App,
) -> gpui::Div {
    let colors = Theme::global(cx).colors;
    div()
        .h(height)
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(Theme::global(cx).radius)
        .overflow_hidden()
        .bg(colors.muted)
        .child(match preview {
            Some(preview) => img(preview.image.clone())
                .size_full()
                .rounded(Theme::global(cx).radius)
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .text_sm()
                .text_color(colors.muted_foreground)
                .child(tr("obs.default"))
                .into_any_element(),
        })
}

fn read_set(set: &ImageSet) -> Result<[Option<Image>; 2]> {
    let path = directory()?;
    let read = |asset| {
        ImageSet::path(asset, &path)
            .map(|file| read_image(&file).map(|(_, image)| image))
            .transpose()
    };
    Ok([read(&set.images[0])?, read(&set.images[1])?])
}

fn save_file(path: &Path, write: impl FnOnce(&mut fs::File) -> Result<()>) -> Result<()> {
    let parent = path.parent().context("Missing settings directory")?;
    fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    write(staged.as_file_mut())?;
    staged.persist(path)?;
    Ok(())
}

impl ObsOverlay {
    fn load() -> Self {
        let mut state = Self {
            ready: true,
            ..Self::default()
        };
        let result = (|| -> Result<()> {
            let path = directory()?;
            match fs::File::open(path.join("settings.json")) {
                Ok(file) => {
                    let preferences: Preferences = serde_json::from_reader(file.take(1024 * 1024))?;
                    ensure!(
                        (!preferences.enabled && preferences.token.is_empty())
                            || preferences.token.len() == 32
                                && preferences
                                    .token
                                    .bytes()
                                    .all(|byte| byte.is_ascii_hexdigit()),
                        "Invalid local overlay link"
                    );
                    state.preferences = preferences;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if state.migrate_library(&path)? {
                state.save_preferences()?;
            }
            for asset in state.preferences.sets.values().flat_map(|set| &set.images) {
                let Some(id) = asset else { continue };
                if state.thumbnails.contains_key(id) {
                    continue;
                }
                let preview = ImageSet::path(asset, &path)
                    .and_then(|file| read_image(&file).ok())
                    .and_then(|(bytes, _)| set_thumbnail(&bytes));
                if let Some(preview) = preview {
                    state.thumbnails.insert(id.clone(), preview);
                }
            }
            if let Some(set) = state
                .preferences
                .active_set
                .as_ref()
                .and_then(|id| state.preferences.sets.get(id))
            {
                state.install_images(read_set(set)?);
            }
            state.sync_settings();
            Ok(())
        })();
        if let Err(error) = result {
            state.error = Some(error.to_string());
        }
        state
    }

    fn migrate_library(&mut self, path: &Path) -> Result<bool> {
        let prefs = &mut self.preferences;
        if prefs.set_format {
            return Ok(false);
        }
        for picture in [Picture::Idle, Picture::Speaking] {
            let legacy = path.join(picture.file());
            if prefs.selected[picture.index()].is_none() && legacy.is_file() {
                let (bytes, _) = read_image(&legacy)?;
                let id = random_id()?;
                save_file(&path.join("library").join(&id), |file| {
                    Ok(file.write_all(&bytes)?)
                })?;
                prefs.selected[picture.index()] = Some(id);
            }
        }
        if prefs.selected.iter().any(Option::is_some) {
            let id = random_id()?;
            prefs.sets.insert(
                id.clone(),
                ImageSet {
                    name: String::new(),
                    images: prefs.selected.clone(),
                },
            );
            prefs.active_set = Some(id);
        }
        for (asset, name) in std::mem::take(&mut prefs.library) {
            if valid_id(&asset) && !prefs.selected.iter().flatten().any(|id| id == &asset) {
                prefs.sets.insert(
                    asset.clone(),
                    ImageSet {
                        name,
                        images: [Some(asset), None],
                    },
                );
            }
        }
        prefs.selected = Default::default();
        prefs.set_format = true;
        Ok(!prefs.sets.is_empty())
    }

    fn install_images(&self, images: [Option<Image>; 2]) {
        let mut data = self.data.write().unwrap();
        for (index, image) in images.into_iter().enumerate() {
            data.set_image(index, image);
        }
    }

    fn discard_unused_asset(&mut self, asset: Option<String>) {
        let Some(asset) = asset.filter(|id| valid_id(id)) else {
            return;
        };
        if !self
            .preferences
            .sets
            .values()
            .any(|set| set.images.iter().flatten().any(|id| id == &asset))
        {
            self.thumbnails.remove(&asset);
            if let Ok(path) = directory() {
                let _ = fs::remove_file(path.join("library").join(asset));
            }
        }
    }

    fn save_preferences(&self) -> Result<()> {
        save_file(&directory()?.join("settings.json"), |file| {
            serde_json::to_writer(file, &self.preferences)?;
            Ok(())
        })
    }

    fn sync_settings(&self) {
        let mut data = self.data.write().unwrap();
        data.groups.clone_from(&self.preferences.groups);
        data.styles.clone_from(&self.preferences.styles);
        data.global = self.preferences.global;
    }

    fn commit(&mut self, cx: &mut Context<Workspace>) {
        self.error = self.save_preferences().err().map(|error| error.to_string());
        self.sync_settings();
        cx.notify();
    }

    fn start(&mut self, runtime: &tokio::runtime::Handle) -> Result<()> {
        if self.preferences.token.is_empty() {
            self.preferences.token = random_id()?;
        }
        self.server = Some(Server::start(
            runtime,
            self.preferences.token.clone(),
            self.data.clone(),
        )?);
        Ok(())
    }
}

impl Workspace {
    pub(super) fn restore_obs_overlay(&mut self, cx: &mut Context<Self>) {
        let task = self.runtime.spawn_blocking(ObsOverlay::load);
        cx.spawn(async move |view, cx| {
            let loaded = task.await;
            let _ = view.update(cx, |view, cx| {
                view.obs_overlay = loaded.unwrap_or_else(|error| ObsOverlay {
                    ready: true,
                    error: Some(error.to_string()),
                    ..ObsOverlay::default()
                });
                view.sync_obs_voice();
                if view.obs_overlay.preferences.enabled {
                    if let Err(error) = view.obs_overlay.start(&view.runtime) {
                        view.obs_overlay.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        let runtime = self.runtime.clone();
        cx.spawn(async move |entity, cx| {
            loop {
                let timer =
                    runtime.spawn(async { tokio::time::sleep(Duration::from_secs(1)).await });
                if timer.await.is_err()
                    || entity
                        .update(cx, |view, cx| view.refresh_obs_portraits(cx))
                        .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn sync_obs_voice(&self) {
        let own = self
            .session
            .as_ref()
            .map(|session| session.user.id.as_str());
        let mut data = self.obs_overlay.data.write().unwrap();
        if data.own_id != own.unwrap_or_default() {
            data.own_id = own.unwrap_or_default().into();
            data.clear_remote();
        }
        data.voice = self.voice.obs_voice_state(own);
        data.participants = if data.voice.connected && own.is_some() {
            self.voice
                .people
                .iter()
                .filter(|person| valid_id(&person.id))
                .map(|person| Participant {
                    id: person.id.clone(),
                    name: person.name.clone(),
                    speaking: if Some(person.id.as_str()) == own {
                        data.voice.speaking
                    } else {
                        person.speaking && !person.microphone_muted
                    },
                })
                .collect()
        } else {
            Vec::new()
        };
        data.retain_remote();
    }

    fn refresh_obs_portraits(&mut self, cx: &mut Context<Self>) {
        let revision = self.account_revision;
        let state = &mut self.obs_overlay;
        if state.server.is_none() || state.batch == Some(revision) {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let ids = {
            let data = state.data.read().unwrap();
            state.fetched.retain(|id, _| {
                data.participants.iter().any(|person| &person.id == id) && data.has_remote(id)
            });
            let mut due = data
                .participants
                .iter()
                .filter(|person| {
                    state
                        .fetched
                        .get(&person.id)
                        .is_none_or(|time| time.elapsed() >= Duration::from_secs(30))
                })
                .collect::<Vec<_>>();
            due.sort_by_key(|person| state.fetched.get(&person.id).copied());
            due.into_iter()
                .take(4)
                .map(|person| person.id.clone())
                .collect::<Vec<_>>()
        };
        if ids.is_empty() {
            return;
        }
        state.batch = Some(revision);
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            let mut fetches = tokio::task::JoinSet::new();
            for id in ids {
                let (api, session) = (api.clone(), session.clone());
                fetches.spawn(async move {
                    let avatar = async {
                        let profile = api.profile(&session, &id).await.ok()?;
                        let bytes = api
                            .server_icon(Some(&session), &profile.avatar_url?)
                            .await
                            .ok()?;
                        Image::from_bytes(bytes).ok()
                    };
                    let (idle, speaking, avatar) = tokio::join!(
                        api.reactive_image(&session, &id, "idle"),
                        api.reactive_image(&session, &id, "speaking"),
                        avatar,
                    );
                    let decode = |result: Result<Option<Vec<u8>>>| {
                        result
                            .ok()
                            .flatten()
                            .and_then(|bytes| Image::from_bytes(bytes).ok())
                    };
                    let images = Portraits {
                        idle: decode(idle),
                        speaking: decode(speaking),
                        avatar,
                    };
                    (id, images)
                });
            }
            let mut portraits = Vec::new();
            while let Some(Ok(portrait)) = fetches.join_next().await {
                portraits.push(portrait);
            }
            portraits
        });
        cx.spawn(async move |entity, cx| {
            let portraits = task.await.unwrap_or_default();
            let _ = entity.update(cx, |view, _| {
                if view.account_revision != revision {
                    return;
                }
                let state = &mut view.obs_overlay;
                state.batch = None;
                let mut data = state.data.write().unwrap();
                for (id, images) in portraits {
                    if data.participants.iter().any(|person| person.id == id) {
                        state.fetched.insert(id.clone(), Instant::now());
                        data.set_remote(id, images);
                    }
                }
            });
        })
        .detach();
    }

    fn toggle_obs_overlay(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.obs_overlay;
        if !state.ready {
            return;
        }
        state.error = None;
        let result = if state.server.take().is_some() {
            state.preferences.enabled = false;
            state.save_preferences()
        } else {
            state.start(&self.runtime).and_then(|_| {
                state.preferences.enabled = true;
                if let Err(error) = state.save_preferences() {
                    state.server = None;
                    state.preferences.enabled = false;
                    return Err(error);
                }
                Ok(())
            })
        };
        if let Err(error) = result {
            state.error = Some(error.to_string());
        }
        self.sync_obs_voice();
        cx.notify();
    }

    fn choose_obs_picture(&mut self, set_id: String, picture: Picture, cx: &mut Context<Self>) {
        if !self.obs_overlay.ready || self.obs_overlay.picking {
            return;
        }
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("obs.choose_image").into()),
        });
        self.obs_overlay.picking = true;
        self.obs_overlay.error = None;
        let runtime = self.runtime.clone();
        cx.spawn(async move |view, cx| {
            let result = async {
                let Some(path) = dialog.await??.and_then(|paths| paths.into_iter().next()) else {
                    return Ok::<_, anyhow::Error>(None);
                };
                runtime
                    .spawn_blocking(move || {
                        let (bytes, image) = read_image(&path)?;
                        let id = random_id()?;
                        let thumbnail = set_thumbnail(&bytes).context("Cannot decode the image")?;
                        save_file(&directory()?.join("library").join(&id), |file| {
                            file.write_all(&bytes)?;
                            Ok(())
                        })?;
                        Ok(Some((id, thumbnail, image)))
                    })
                    .await?
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                view.obs_overlay.picking = false;
                match result {
                    Ok(Some((id, thumbnail, image))) => {
                        let state = &mut view.obs_overlay;
                        if let Some(set) = state.preferences.sets.get_mut(&set_id) {
                            let old = set.images[picture.index()].replace(id.clone());
                            state.thumbnails.insert(id, thumbnail);
                            if state.preferences.active_set.as_ref() == Some(&set_id) {
                                state
                                    .data
                                    .write()
                                    .unwrap()
                                    .set_image(picture.index(), Some(image));
                            }
                            state.commit(cx);
                            if state.error.is_none() {
                                state.discard_unused_asset(old);
                            }
                        } else {
                            state.discard_unused_asset(Some(id));
                        }
                    }
                    Ok(None) => {}
                    Err(error) => view.obs_overlay.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn obs_overlay_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        settings_card(tr("obs.title"), Some(tr("obs.description")), cx).child(
            controls::labelled_action("obs-configure", tr("obs.configure"))
                .disabled(!self.obs_overlay.ready)
                .on_click(cx.listener(|view, _, window, cx| {
                    let group_name =
                        cx.new(|cx| InputState::new(window, cx).placeholder(tr("obs.group_name")));
                    let user_id =
                        cx.new(|cx| InputState::new(window, cx).placeholder(tr("obs.user_id")));
                    let set_name =
                        cx.new(|cx| InputState::new(window, cx).placeholder(tr("obs.set_name")));
                    view.obs_overlay.editing_set = None;
                    view.open_modal(
                        ModalContent::ReactiveImages {
                            group_name,
                            user_id,
                            set_name,
                        },
                        window,
                        cx,
                    );
                })),
        )
    }

    fn copy_obs_source(&self, source: &str, cx: &mut Context<Self>) {
        if self.obs_overlay.server.is_some() {
            cx.write_to_clipboard(ClipboardItem::new_string(obs_rpc::url(
                &self.obs_overlay.preferences.token,
                source,
            )));
        }
    }

    fn clear_obs_set_picture(&mut self, id: &str, picture: Picture, cx: &mut Context<Self>) {
        let state = &mut self.obs_overlay;
        if state.picking {
            return;
        }
        let Some(set) = state.preferences.sets.get_mut(id) else {
            return;
        };
        let asset = set.images[picture.index()].take();
        if state.preferences.active_set.as_deref() == Some(id) {
            state.data.write().unwrap().set_image(picture.index(), None);
        }
        state.commit(cx);
        if state.error.is_none() {
            state.discard_unused_asset(asset);
        }
    }

    fn apply_obs_set(&mut self, id: String, cx: &mut Context<Self>) {
        let state = &mut self.obs_overlay;
        if state.picking {
            return;
        }
        let Some(set) = state.preferences.sets.get(&id).cloned() else {
            return;
        };
        state.picking = true;
        let task = self.runtime.spawn_blocking(move || read_set(&set));
        cx.spawn(async move |entity, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = entity.update(cx, |view, cx| {
                let state = &mut view.obs_overlay;
                state.picking = false;
                match result {
                    Ok(images) => {
                        state.preferences.active_set = Some(id);
                        state.install_images(images);
                        state.commit(cx);
                    }
                    Err(error) => state.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn remove_obs_set(&mut self, id: &str, cx: &mut Context<Self>) {
        let state = &mut self.obs_overlay;
        if state.picking {
            return;
        }
        let Some(set) = state.preferences.sets.remove(id) else {
            return;
        };
        if state.preferences.active_set.as_deref() == Some(id) {
            state.preferences.active_set = None;
            state.install_images([None, None]);
        }
        state.editing_set = None;
        state.commit(cx);
        if state.error.is_none() {
            for asset in set.images {
                state.discard_unused_asset(asset);
            }
        }
    }

    fn publish_obs_set(&mut self, remove: bool, cx: &mut Context<Self>) {
        let state = &mut self.obs_overlay;
        if state.publishing {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let images = if remove {
            [None, None]
        } else {
            let data = state.data.read().unwrap();
            [data.local_image(0), data.local_image(1)]
        };
        state.publishing = true;
        state.error = None;
        state.notice = None;
        let revision = self.account_revision;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            for (picture, image) in [Picture::Idle, Picture::Speaking].into_iter().zip(images) {
                api.publish_reactive_image(&session, picture.slot(), image)
                    .await?;
            }
            Ok(())
        });
        cx.spawn(async move |entity, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = entity.update(cx, |view, cx| {
                let state = &mut view.obs_overlay;
                state.publishing = false;
                if view.account_revision == revision {
                    match result {
                        Ok(()) => {
                            state.notice = Some(if remove {
                                "obs.unpublished"
                            } else {
                                "obs.published"
                            });
                            state.fetched.remove(&state.data.read().unwrap().own_id);
                        }
                        Err(error) => state.error = Some(error.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn obs_images(
        &self,
        name_input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = &self.obs_overlay;
        let can_publish = self.session.is_some() && !state.publishing && !state.picking;
        let mut body = div().flex().flex_col().gap_3();
        if let Some((id, set)) = state
            .editing_set
            .as_ref()
            .and_then(|id| state.preferences.sets.get(id).map(|set| (id, set)))
        {
            let save_id = id.clone();
            let remove_id = id.clone();
            let name = name_input.clone();
            return body
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(
                            controls::labelled_action("obs-library-back", tr("common.back"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.obs_overlay.editing_set = None;
                                    cx.notify();
                                })),
                        )
                        .child(div().child(tr("obs.edit_set"))),
                )
                .child(Input::new(name_input))
                .child(div().flex().flex_wrap().gap_3().children(
                    [Picture::Idle, Picture::Speaking].map(|picture| {
                        let clear_id = id.clone();
                        let id = id.clone();
                        let asset = &set.images[picture.index()];
                        let (title, label) = if picture.index() == 0 {
                            ("obs.preview_idle", "obs.edit_idle")
                        } else {
                            ("obs.preview_speaking", "obs.edit_speaking")
                        };
                        let inherited =
                            picture.index() == 1 && asset.is_none() && set.images[0].is_some();
                        let preview = asset
                            .as_ref()
                            .or_else(|| {
                                if inherited {
                                    set.images[0].as_ref()
                                } else {
                                    None
                                }
                            })
                            .and_then(|asset| state.thumbnails.get(asset));
                        settings_card(tr(title), None, cx)
                            .min_w(px(210.))
                            .flex_1()
                            .child(preview_frame(preview, px(180.), cx))
                            .children(preview.map(|preview| {
                                div()
                                    .text_sm()
                                    .child(format!("{} × {} px", preview.width, preview.height))
                            }))
                            .when(inherited, |card| {
                                card.child(div().text_sm().child(tr("obs.preview_inherited")))
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        controls::labelled_action(picture.slot(), tr(label))
                                            .disabled(state.picking)
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                view.choose_obs_picture(id.clone(), picture, cx)
                                            })),
                                    )
                                    .child(
                                        controls::labelled_action(
                                            gpui::SharedString::from(format!(
                                                "obs-clear-{}",
                                                picture.slot()
                                            )),
                                            tr("obs.reset_slot"),
                                        )
                                        .disabled(state.picking || asset.is_none())
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                view.clear_obs_set_picture(&clear_id, picture, cx)
                                            }),
                                        ),
                                    ),
                            )
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            controls::labelled_action("obs-set-save", tr("common.save"))
                                .disabled(state.picking)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let state = &mut view.obs_overlay;
                                    if let Some(set) = state.preferences.sets.get_mut(&save_id) {
                                        set.name =
                                            name.read(cx).value().trim().chars().take(64).collect();
                                    }
                                    state.editing_set = None;
                                    state.commit(cx);
                                })),
                        )
                        .child(
                            controls::labelled_action("obs-set-remove", tr("obs.delete_set"))
                                .disabled(state.picking)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.remove_obs_set(&remove_id, cx)
                                })),
                        ),
                );
        }

        let colors = Theme::global(cx).colors;
        let create_name = name_input.clone();
        body = body
            .child(
                controls::switch_row("obs-enabled", tr("obs.enable"), state.server.is_some(), cx)
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_obs_overlay(cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        controls::labelled_action("obs-copy", tr("obs.copy_url"))
                            .disabled(state.server.is_none())
                            .on_click(cx.listener(|view, _, _, cx| view.copy_obs_source("", cx))),
                    )
                    .child(
                        controls::labelled_action("obs-publish-set", tr("obs.publish"))
                            .disabled(!can_publish || state.preferences.active_set.is_none())
                            .on_click(
                                cx.listener(|view, _, _, cx| view.publish_obs_set(false, cx)),
                            ),
                    )
                    .child(
                        controls::labelled_action("obs-unpublish-set", tr("obs.unpublish"))
                            .disabled(!can_publish)
                            .on_click(cx.listener(|view, _, _, cx| view.publish_obs_set(true, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tr("obs.library")),
                    )
                    .child(
                        controls::labelled_action("obs-create-set", tr("obs.create_set"))
                            .disabled(state.picking || state.preferences.sets.len() >= 32)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let state = &mut view.obs_overlay;
                                match random_id() {
                                    Ok(id) => {
                                        create_name.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                        state
                                            .preferences
                                            .sets
                                            .insert(id.clone(), ImageSet::default());
                                        state.editing_set = Some(id);
                                        state.commit(cx);
                                    }
                                    Err(error) => {
                                        state.error = Some(error.to_string());
                                        cx.notify();
                                    }
                                }
                            })),
                    ),
            );
        let cards = state.preferences.sets.iter().map(|(id, set)| {
            let apply = id.clone();
            let edit = id.clone();
            let edit_name = name_input.clone();
            let title = if set.name.is_empty() {
                tr("obs.untitled_set").to_owned()
            } else {
                set.name.clone()
            };
            let name = set.name.clone();
            let active = state.preferences.active_set.as_ref() == Some(id);
            let preview = set.images[0]
                .as_ref()
                .and_then(|asset| state.thumbnails.get(asset));
            div()
                .w(px(200.))
                .max_w_full()
                .flex()
                .flex_col()
                .gap_2()
                .p_2()
                .border_1()
                .border_color(if active { colors.ring } else { colors.border })
                .rounded(Theme::global(cx).radius)
                .overflow_hidden()
                .child(preview_frame(preview, px(106.), cx))
                .child(div().truncate().child(title))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .child(
                            controls::labelled_action(
                                gpui::SharedString::from(format!("obs-apply-{id}")),
                                tr(if active {
                                    "obs.applied"
                                } else {
                                    "common.apply"
                                }),
                            )
                            .disabled(
                                active || state.picking || set.images.iter().all(Option::is_none),
                            )
                            .on_click(cx.listener(
                                move |view, _, _, cx| view.apply_obs_set(apply.clone(), cx),
                            )),
                        )
                        .child(
                            controls::labelled_action(
                                gpui::SharedString::from(format!("obs-edit-{id}")),
                                tr("common.edit"),
                            )
                            .disabled(state.picking)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    edit_name.update(cx, |input, cx| {
                                        input.set_value(name.clone(), window, cx)
                                    });
                                    view.obs_overlay.editing_set = Some(edit.clone());
                                    cx.notify();
                                },
                            )),
                        ),
                )
        });
        body.child(div().flex().flex_wrap().gap_3().children(cards))
    }

    fn obs_users(&self) -> BTreeMap<String, String> {
        let data = self.obs_overlay.data.read().unwrap();
        let mut users = data
            .participants
            .iter()
            .map(|person| (person.id.clone(), person.name.clone()))
            .collect::<BTreeMap<_, _>>();
        if let Some(session) = &self.session {
            users.insert(session.user.id.clone(), session.user.username.clone());
        }
        for id in self.obs_overlay.preferences.styles.keys().chain(
            self.obs_overlay
                .preferences
                .groups
                .values()
                .flat_map(|group| group.users.iter().chain(group.excluded.iter().flatten())),
        ) {
            users.entry(id.clone()).or_insert_with(|| id.clone());
        }
        users
    }

    fn set_obs_style(&mut self, style: Style, cx: &mut Context<Self>) {
        let state = &mut self.obs_overlay;
        if let Some(id) = &state.user {
            state.preferences.styles.insert(id.clone(), style);
        } else {
            state.preferences.global = style;
        }
        state.commit(cx);
    }

    fn obs_motion(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.obs_overlay;
        let override_style = state
            .user
            .as_ref()
            .and_then(|id| state.preferences.styles.get(id));
        let style = override_style.copied().unwrap_or(state.preferences.global);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        controls::labelled_action("obs-global", tr("obs.global"))
                            .disabled(state.user.is_none())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.obs_overlay.user = None;
                                cx.notify();
                            })),
                    )
                    .children(self.obs_users().into_iter().map(|(id, name)| {
                        controls::labelled_action(
                            gpui::SharedString::from(format!("obs-style-{id}")),
                            name,
                        )
                        .disabled(state.user.as_ref() == Some(&id))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.obs_overlay.user = Some(id.clone());
                            cx.notify();
                        }))
                    })),
            )
            .child(
                settings_card(tr("obs.motion"), None, cx).child(
                    div().flex().flex_wrap().gap_2().children(
                        [
                            (Animation::Bounce, "obs.bounce"),
                            (Animation::BounceOnce, "obs.bounce_once"),
                            (Animation::Shake, "obs.shake"),
                            (Animation::None, "obs.no_animation"),
                        ]
                        .map(|(animation, label)| {
                            controls::labelled_action(label, tr(label))
                                .disabled(style.animation == animation)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.set_obs_style(Style { animation, ..style }, cx)
                                }))
                        }),
                    ),
                ),
            )
            .child(
                settings_card(tr("obs.shade"), None, cx).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children([0, 10, 18, 30, 45, 60, 80].map(|shade| {
                            controls::labelled_action(
                                gpui::SharedString::from(format!("obs-shade-{shade}")),
                                format!("{shade}%"),
                            )
                            .disabled(style.shade == shade)
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.set_obs_style(Style { shade, ..style }, cx)
                                },
                            ))
                        })),
                ),
            )
            .children(state.user.as_ref().map(|id| {
                let id = id.clone();
                controls::labelled_action("obs-reset-style", tr("obs.use_global"))
                    .disabled(override_style.is_none())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.obs_overlay.preferences.styles.remove(&id);
                        view.obs_overlay.commit(cx);
                    }))
            }))
    }

    fn edit_obs_group(&mut self, edit: impl FnOnce(&mut Group), cx: &mut Context<Self>) {
        let state = &mut self.obs_overlay;
        if let Some(group) = state
            .group
            .as_ref()
            .and_then(|id| state.preferences.groups.get_mut(id))
        {
            edit(group);
            state.commit(cx);
        }
    }

    fn change_obs_group_member(&mut self, id: &str, exclude: bool, cx: &mut Context<Self>) {
        if !valid_id(id) {
            return;
        }
        self.edit_obs_group(
            |group| {
                let excluded = group.excluded.get_or_insert_with(|| {
                    if group.mode == GroupMode::Exclude {
                        std::mem::take(&mut group.users)
                    } else {
                        BTreeSet::new()
                    }
                });
                let list = if exclude { excluded } else { &mut group.users };
                if !list.remove(id) && list.len() < 128 {
                    list.insert(id.to_owned());
                }
            },
            cx,
        );
    }

    fn obs_group_members(
        &self,
        group: &Group,
        users: &BTreeMap<String, String>,
        exclude: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (key, title) = if exclude {
            ("exclude", tr("obs.group_exclude"))
        } else {
            ("include", tr("obs.group_include"))
        };
        let empty = BTreeSet::new();
        let list = match (&group.excluded, exclude) {
            (Some(list), true) => list,
            (Some(_), false) => &group.users,
            (None, _) if exclude == (group.mode == GroupMode::Exclude) => &group.users,
            _ => &empty,
        };
        settings_card(title, None, cx)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(users.iter().map(|(id, name)| {
                        let id = id.clone();
                        let label = if list.contains(&id) {
                            format!("✓ {name}")
                        } else {
                            name.clone()
                        };
                        controls::labelled_action(
                            gpui::SharedString::from(format!("obs-{key}-{id}")),
                            label,
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.change_obs_group_member(&id, exclude, cx)
                        }))
                    })),
            )
    }

    fn obs_group_options(&self, group: &Group, cx: &mut Context<Self>) -> impl IntoElement {
        let style = group.style.unwrap_or(self.obs_overlay.preferences.global);
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                div().flex_1().min_w(px(210.)).child(
                    settings_card(tr("obs.motion"), None, cx)
                        .child(
                            div().flex().flex_wrap().gap_1().children(
                                [
                                    (Animation::Bounce, "obs.bounce"),
                                    (Animation::BounceOnce, "obs.bounce_once"),
                                    (Animation::Shake, "obs.shake"),
                                    (Animation::None, "obs.no_animation"),
                                ]
                                .map(|(animation, label)| {
                                    controls::labelled_action(label, tr(label))
                                        .disabled(
                                            group.style.is_some() && style.animation == animation,
                                        )
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.edit_obs_group(
                                                |group| {
                                                    group.style = Some(Style { animation, ..style })
                                                },
                                                cx,
                                            )
                                        }))
                                }),
                            ),
                        )
                        .child(div().child(tr("obs.shade")))
                        .child(div().flex().flex_wrap().gap_1().children(
                            [0, 18, 30, 45, 60, 80].map(|shade| {
                                controls::labelled_action(
                                    gpui::SharedString::from(format!("obs-group-shade-{shade}")),
                                    format!("{shade}%"),
                                )
                                .disabled(group.style.is_some() && style.shade == shade)
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.edit_obs_group(
                                            |group| group.style = Some(Style { shade, ..style }),
                                            cx,
                                        )
                                    },
                                ))
                            }),
                        ))
                        .child(
                            controls::labelled_action("obs-group-global", tr("obs.use_global"))
                                .disabled(group.style.is_none())
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.edit_obs_group(|group| group.style = None, cx)
                                })),
                        ),
                ),
            )
            .child(
                div().flex_1().min_w(px(210.)).child(
                    settings_card(tr("obs.group_display"), None, cx)
                        .child(
                            controls::switch_row(
                                "obs-group-names",
                                tr("obs.show_names"),
                                group.show_names,
                                cx,
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.edit_obs_group(
                                    |group| group.show_names = !group.show_names,
                                    cx,
                                )
                            })),
                        )
                        .child(
                            controls::switch_row(
                                "obs-only-speaking",
                                tr("obs.only_speaking"),
                                group.only_speaking,
                                cx,
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.edit_obs_group(
                                    |group| group.only_speaking = !group.only_speaking,
                                    cx,
                                )
                            })),
                        )
                        .child(div().child(tr("obs.spacing")))
                        .child(div().flex().flex_wrap().gap_1().children([0, 8, 24].map(
                            |spacing| {
                                controls::labelled_action(
                                    gpui::SharedString::from(format!("obs-spacing-{spacing}")),
                                    format!("{spacing} px"),
                                )
                                .disabled(group.spacing.unwrap_or(8) == spacing)
                                .on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        view.edit_obs_group(
                                            |group| group.spacing = Some(spacing),
                                            cx,
                                        )
                                    },
                                ))
                            },
                        ))),
                ),
            )
    }

    fn obs_groups(
        &self,
        group_name: &Entity<InputState>,
        user_id: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = &self.obs_overlay;
        let enabled = state.server.is_some();
        let users = self.obs_users();
        let group_input = group_name.clone();
        let rename_input = group_name.clone();
        let group_user_input = user_id.clone();
        let individual_input = user_id.clone();
        let motion_input = user_id.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div().flex().gap_2().child(Input::new(group_name)).child(
                    controls::labelled_action("obs-create-group", tr("obs.create_group"))
                        .disabled(state.preferences.groups.len() >= 16)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let name = group_input
                                .read(cx)
                                .value()
                                .trim()
                                .chars()
                                .take(64)
                                .collect::<String>();
                            if name.is_empty() {
                                return;
                            }
                            let state = &mut view.obs_overlay;
                            match random_id() {
                                Ok(id) => {
                                    state.preferences.groups.insert(
                                        id.clone(),
                                        Group {
                                            name,
                                            excluded: Some(BTreeSet::new()),
                                            ..Group::default()
                                        },
                                    );
                                    state.group = Some(id);
                                    state.commit(cx);
                                }
                                Err(error) => {
                                    state.error = Some(error.to_string());
                                    cx.notify();
                                }
                            }
                        })),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(state.preferences.groups.iter().map(|(id, group)| {
                        let id = id.clone();
                        controls::labelled_action(
                            gpui::SharedString::from(format!("obs-group-{id}")),
                            group.name.clone(),
                        )
                        .disabled(state.group.as_ref() == Some(&id))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.obs_overlay.group = Some(id.clone());
                            cx.notify();
                        }))
                    })),
            )
            .children(
                state
                    .group
                    .as_ref()
                    .and_then(|id| state.preferences.groups.get(id).map(|group| (id, group)))
                    .map(|(id, group)| {
                        let link = format!("group/{id}");
                        let group_key = id.clone();
                        settings_card(group.name.clone(), Some(tr("obs.group_hint")), cx)
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(
                                        controls::labelled_action(
                                            "obs-rename-group",
                                            tr("obs.rename_group"),
                                        )
                                        .on_click(
                                            cx.listener({
                                                let rename_input = rename_input.clone();
                                                move |view, _, _, cx| {
                                                    let name = rename_input
                                                        .read(cx)
                                                        .value()
                                                        .trim()
                                                        .chars()
                                                        .take(64)
                                                        .collect::<String>();
                                                    if !name.is_empty() {
                                                        view.edit_obs_group(
                                                            |group| group.name = name,
                                                            cx,
                                                        );
                                                    }
                                                }
                                            }),
                                        ),
                                    )
                                    .child(
                                        controls::labelled_action(
                                            "obs-group-copy",
                                            tr("obs.copy_url"),
                                        )
                                        .disabled(!enabled)
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                view.copy_obs_source(&link, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        controls::labelled_action(
                                            "obs-group-delete",
                                            tr("obs.delete_group"),
                                        )
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                view.obs_overlay
                                                    .preferences
                                                    .groups
                                                    .remove(&group_key);
                                                view.obs_overlay.group = None;
                                                view.obs_overlay.commit(cx);
                                            }),
                                        ),
                                    ),
                            )
                            .child(self.obs_group_options(group, cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .child(div().flex_1().min_w(px(210.)).child(
                                        self.obs_group_members(
                                            group,
                                            &users,
                                            false,
                                            cx,
                                        ),
                                    ))
                                    .child(div().flex_1().min_w(px(210.)).child(
                                        self.obs_group_members(
                                            group,
                                            &users,
                                            true,
                                            cx,
                                        ),
                                    )),
                            )
                            .child(
                                settings_card(tr("obs.add_by_id"), None, cx)
                                    .child(Input::new(&group_user_input))
                                    .child(div().flex().flex_wrap().gap_2().children(
                                        [false, true].map(|exclude| {
                                            let input = group_user_input.clone();
                                            controls::labelled_action(
                                                ("obs-group-manual-member", usize::from(exclude)),
                                                if exclude { tr("obs.group_exclude") } else { tr("obs.group_include") },
                                            )
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                let id = input.read(cx).value().trim().to_owned();
                                                view.change_obs_group_member(&id, exclude, cx);
                                            }))
                                        })
                                    )),
                            )
                    }),
            )
            .child(
                settings_card(tr("obs.individual"), None, cx)
                    .when(state.group.is_none(), |card| {
                        card.child(Input::new(user_id))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                controls::labelled_action("obs-id-copy", tr("obs.copy_url"))
                                    .disabled(!enabled)
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let id = individual_input.read(cx).value();
                                        if valid_id(id.trim()) {
                                            view.copy_obs_source(
                                                &format!("user/{}", id.trim()),
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(
                                controls::labelled_action("obs-id-style", tr("obs.motion"))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        let id = motion_input.read(cx).value().trim().to_owned();
                                        if valid_id(&id) {
                                            view.obs_overlay.user = Some(id);
                                            view.obs_overlay.tab = Tab::Motion;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(users.into_iter().map(|(id, name)| {
                                let link = format!("user/{id}");
                                controls::labelled_action(
                                    gpui::SharedString::from(format!("obs-individual-{id}")),
                                    name,
                                )
                                .disabled(!enabled)
                                .on_click(cx.listener(
                                    move |view, _, _, cx| view.copy_obs_source(&link, cx),
                                ))
                            })),
                    ),
            )
    }

    pub(super) fn obs_body(
        &self,
        group_name: &Entity<InputState>,
        user_id: &Entity<InputState>,
        set_name: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = &self.obs_overlay;
        let colors = Theme::global(cx).colors;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.foreground)
            .child(
                div().flex().gap_2().p_3().children(
                    [
                        (Tab::Images, "obs.images"),
                        (Tab::Motion, "obs.motion"),
                        (Tab::Groups, "obs.groups"),
                    ]
                    .map(|(tab, label)| {
                        controls::labelled_action(
                            gpui::SharedString::from(format!("obs-tab-{label}")),
                            tr(label),
                        )
                        .disabled(state.tab == tab)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.obs_overlay.tab = tab;
                            cx.notify();
                        }))
                    }),
                ),
            )
            .children(
                state
                    .error
                    .as_ref()
                    .map(|error| div().px_3().text_color(colors.danger).child(error.clone())),
            )
            .children(state.notice.map(|notice| div().px_3().child(tr(notice))))
            .child(
                div()
                    .id("obs-content")
                    .min_h(px(0.))
                    .flex_1()
                    .overflow_y_scroll()
                    .p_3()
                    .child(match state.tab {
                        Tab::Images => self.obs_images(set_name, cx).into_any_element(),
                        Tab::Motion => self.obs_motion(cx).into_any_element(),
                        Tab::Groups => self.obs_groups(group_name, user_id, cx).into_any_element(),
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_keeps_source_dimensions_when_downscaled() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(752, 1000)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let preview = set_thumbnail(bytes.get_ref()).unwrap();
        assert_eq!((preview.width, preview.height), (752, 1000));
        assert!(set_thumbnail(b"invalid image").is_none());
    }

    #[test]
    fn legacy_library_preserves_selected_pair_and_unused_images() {
        let directory = tempfile::tempdir().unwrap();
        let mut state = ObsOverlay::default();
        state.preferences.selected = [Some("old-idle".into()), Some("old-speaking".into())];
        state.preferences.library = BTreeMap::from([
            ("old-idle".into(), "Selected idle".into()),
            ("old-speaking".into(), "Selected speaking".into()),
            ("unused".into(), "Unused picture".into()),
        ]);
        assert!(state.migrate_library(directory.path()).unwrap());
        let active = &state.preferences.sets[state.preferences.active_set.as_ref().unwrap()];
        assert_eq!(
            active.images,
            [Some("old-idle".into()), Some("old-speaking".into())]
        );
        assert_eq!(
            state.preferences.sets["unused"].images,
            [Some("unused".into()), None]
        );
        assert!(!state.migrate_library(directory.path()).unwrap());
        assert_eq!(state.preferences.sets.len(), 2);
    }
}
