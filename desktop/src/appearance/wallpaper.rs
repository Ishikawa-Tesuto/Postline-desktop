mod aero;
use super::{
    themes::{self, ThemeLibrary},
    AppearancePreferences, ClientOptions,
};
use crate::locale::tr;
use gpui::{div, img, prelude::*, App, Global, ObjectFit, PathPromptOptions, RenderImage};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_BYTES: u64 = 24 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Options {
    pub wallpaper_strength: u8,
    pub wallpaper_fit: bool,
    #[serde(default)]
    pub still: bool,
    pub transparency: [u8; 8],
}

impl From<ClientOptions> for Options {
    fn from(value: ClientOptions) -> Self {
        Self {
            wallpaper_strength: value.wallpaper_strength,
            wallpaper_fit: value.wallpaper_fit,
            still: false,
            transparency: value.transparency,
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        ClientOptions::default().into()
    }
}

#[derive(Default)]
pub(crate) struct Wallpaper {
    theme: String,
    animation: Option<gpui::Entity<aero::Loop>>,
    revision: u64,
    pub options: Options,
    pub image: Option<Arc<RenderImage>>,
    pub busy: bool,
    pub error: Option<String>,
}

impl Global for Wallpaper {}

const AERO: &str = "frutiger-aero";
// Small references make copies independent without duplicating the bundled asset.
const LOOP: &[u8] = b"Postline:FrutigerAero:v1";
const OFF: &[u8] = b"Postline:NoWallpaper:v1";

fn reference(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match path.metadata() {
        Ok(info) if info.len() <= 64 => fs::read(path).map(Some),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn save_reference(path: &Path, value: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    pending.write_all(value)?;
    pending.persist(path)?;
    Ok(())
}

enum Change {
    Builtin,
    Restore,
    Replace(PathBuf),
    Remove,
}

fn update_file(target: &Path, change: Change) -> io::Result<Option<Arc<RenderImage>>> {
    if matches!(change, Change::Remove) {
        return match fs::remove_file(target) {
            Ok(()) => Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        };
    }
    let source = match &change {
        Change::Replace(path) => path.as_path(),
        _ => target,
    };
    let file = match fs::File::open(source) {
        Err(err) if matches!(change, Change::Restore) && err.kind() == io::ErrorKind::NotFound => {
            return Ok(None)
        }
        result => result?,
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let image = crate::server_icons::decode_wallpaper(&bytes).ok_or(io::ErrorKind::InvalidData)?;
    if matches!(change, Change::Replace(_)) {
        let parent = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        pending.write_all(&bytes)?;
        pending.persist(target)?;
    }
    Ok(Some(image))
}

// Encoding also distinguishes theme IDs differing only in case on Windows.
fn directory(root: &Path, id: &str) -> PathBuf {
    let key: String = id.bytes().map(|b| format!("{b:02x}")).collect();
    root.join("wallpapers").join(key)
}

fn migrate(root: &Path, dir: &Path, legacy: Options) -> io::Result<()> {
    let old = root.join("chat-wallpaper");
    if old.try_exists()? && !dir.join("image").try_exists()? {
        themes::write_json(&dir.join("options.json"), &legacy)?;
        fs::rename(old, dir.join("image"))?;
    }
    Ok(())
}

fn read_options(dir: &Path) -> Options {
    fs::read(dir.join("options.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Options>(&bytes).ok())
        .filter(|o| o.wallpaper_strength <= 100 && o.transparency.iter().all(|n| *n <= 100))
        .unwrap_or_default()
}

pub(crate) fn copy_theme(catalog: &Path, from: &str, to: &str) -> io::Result<()> {
    let root = catalog.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let source = directory(root, from);
    let target = directory(root, to);
    if from == to {
        return Ok(());
    }
    let exists = source.join("image").try_exists()?;
    if !exists && from != AERO {
        return Ok(());
    }
    if source.join("options.json").try_exists()? {
        themes::write_json(&target.join("options.json"), &read_options(&source))?;
    }
    if !exists {
        return save_reference(&target.join("image"), LOOP);
    }
    fs::create_dir_all(&target)?;
    let mut pending = tempfile::NamedTempFile::new_in(&target)?;
    io::copy(&mut fs::File::open(source.join("image"))?, &mut pending)?;
    pending.persist(target.join("image"))?;
    Ok(())
}

pub(crate) fn forget_theme(catalog: &Path, id: &str) {
    if let Some(root) = catalog.parent() {
        let dir = directory(root, id);
        let _ = fs::remove_file(dir.join("image"));
        let _ = fs::remove_file(dir.join("options.json"));
        let _ = fs::remove_dir(dir);
    }
}

pub(crate) fn set_options(cx: &mut App, change: impl FnOnce(&mut Options)) {
    let Some(root) = cx
        .global::<ThemeLibrary>()
        .path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_owned)
    else {
        return;
    };
    let state = cx.global_mut::<Wallpaper>();
    if state.busy || state.image.is_none() {
        return;
    }
    let mut options = state.options;
    change(&mut options);
    let dir = directory(&root, &state.theme);
    match themes::write_json(&dir.join("options.json"), &options) {
        Ok(()) => {
            state.options = options;
            state.error = None;
        }
        Err(error) => state.error = Some(error.to_string()),
    }
}

pub(crate) fn install(cx: &mut App) {
    cx.set_global(Wallpaper::default());
    activate(cx);
}

pub(crate) fn activate(cx: &mut App) {
    let id = cx.global::<ThemeLibrary>().effective_ref().id.clone();
    let state = cx.global_mut::<Wallpaper>();
    if state.theme == id {
        return;
    }
    let first = state.theme.is_empty();
    state.animation = None;
    let old = state.image.take();
    state.theme = id;
    state.busy = false;
    state.options = Options::default();
    if let Some(old) = old {
        cx.drop_image(old, None);
    }
    start(Change::Restore, first, cx);
}

pub(crate) fn choose(cx: &mut App) {
    if cx.global::<Wallpaper>().busy {
        return;
    }
    let selected = cx.global::<Wallpaper>().theme.clone();
    cx.global_mut::<Wallpaper>().busy = true;
    let dialog = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(tr("wallpaper.choose").into()),
    });
    cx.spawn(async move |cx| {
        let result = dialog.await;
        let _ = cx.update(|cx| {
            if cx.global::<Wallpaper>().theme != selected {
                return;
            }
            cx.global_mut::<Wallpaper>().busy = false;
            match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        start(Change::Replace(path), false, cx);
                    }
                }
                Ok(Ok(None)) => {}
                _ => cx.global_mut::<Wallpaper>().error = Some(tr("wallpaper.failed").into()),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

pub(crate) fn has_loop(cx: &App) -> bool {
    cx.global::<Wallpaper>().animation.is_some()
}

pub(crate) fn can_restore_aero(cx: &App) -> bool {
    let state = cx.global::<Wallpaper>();
    state.theme == AERO && state.animation.is_none()
}

pub(crate) fn restore_aero(cx: &mut App) {
    if can_restore_aero(cx) {
        start(Change::Builtin, false, cx);
    }
}

pub(crate) fn remove(cx: &mut App) {
    start(Change::Remove, false, cx);
}

type Loaded = (Option<Arc<RenderImage>>, Options, Option<aero::Loop>);

fn load_theme(dir: &Path, target: &str, change: Change) -> io::Result<Loaded> {
    let path = dir.join("image");
    let mut options = read_options(dir);
    let saved = if matches!(change, Change::Restore) {
        reference(&path)?
    } else {
        None
    };
    let mut animation = None;
    let image = match change {
        Change::Remove if target == AERO => {
            save_reference(&path, OFF)?;
            None
        }
        Change::Restore if saved.as_deref() == Some(OFF) => None,
        Change::Builtin | Change::Restore
            if matches!(change, Change::Builtin)
                || (target == AERO && !path.try_exists()?)
                || saved.as_deref() == Some(LOOP) =>
        {
            let player = aero::Loop::open().ok_or(io::ErrorKind::InvalidData)?;
            if matches!(change, Change::Builtin) {
                save_reference(&path, LOOP)?;
            }
            if !dir.join("options.json").exists() {
                options.wallpaper_strength = 55;
                options.transparency = [100, 50, 50, 50, 25, 25, 25, 0];
            }
            let poster = player.poster();
            animation = Some(player);
            Some(poster)
        }
        _ => update_file(&path, change)?,
    };
    Ok::<_, io::Error>((image, options, animation))
}

fn start(change: Change, first: bool, cx: &mut App) {
    let legacy = Options::from(cx.global::<AppearancePreferences>().options);
    let state = cx.global_mut::<Wallpaper>();
    if state.busy {
        return;
    }
    state.busy = true;
    state.error = None;
    let theme = state.theme.clone();
    state.revision = state.revision.wrapping_add(1);
    let revision = state.revision;
    let target = theme.clone();
    let task = cx.background_executor().spawn(async move {
        let root = dirs::config_dir().ok_or(io::ErrorKind::NotFound)?;
        let root = root.join("Postline");
        let dir = directory(&root, &target);
        if first {
            migrate(&root, &dir, legacy)?;
        }
        load_theme(&dir, &target, change)
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = cx.update(|cx| {
            let state = cx.global_mut::<Wallpaper>();
            if state.theme != theme || state.revision != revision {
                return;
            }
            state.busy = false;
            match result {
                Ok((image, options, animation)) => {
                    let animation = animation.map(|player| {
                        cx.new(|cx| {
                            cx.on_release(|player: &mut aero::Loop, cx| {
                                cx.drop_image(player.poster(), None)
                            })
                            .detach();
                            player
                        })
                    });
                    let state = cx.global_mut::<Wallpaper>();
                    state.animation = animation;
                    state.options = options;
                    if let Some(old) = std::mem::replace(&mut state.image, image) {
                        cx.drop_image(old, None);
                    }
                }
                Err(error) => {
                    state.error = Some(if error.kind() == io::ErrorKind::InvalidData {
                        tr("wallpaper.invalid").to_owned()
                    } else {
                        format!("{} · {error}", tr("wallpaper.failed"))
                    })
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Region {
    Canvas,
    Rail,
    Navigation,
    Members,
    Toolbar,
    Dock,
    Composer,
    Dialog,
}

impl Region {
    pub const ALL: [Self; 8] = [
        Self::Canvas,
        Self::Rail,
        Self::Navigation,
        Self::Members,
        Self::Toolbar,
        Self::Dock,
        Self::Composer,
        Self::Dialog,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Canvas => "wallpaper.canvas",
            Self::Rail => "wallpaper.rail",
            Self::Navigation => "wallpaper.navigation",
            Self::Members => "wallpaper.members",
            Self::Toolbar => "wallpaper.toolbar",
            Self::Dock => "wallpaper.dock",
            Self::Composer => "wallpaper.composer",
            Self::Dialog => "wallpaper.dialog",
        }
    }

    pub fn tint(self, color: impl Into<gpui::Background>, cx: &App) -> gpui::Background {
        let color = color.into();
        if !enabled(cx) {
            return color;
        }
        let options = cx.global::<Wallpaper>().options;
        color.opacity(1. - f32::from(options.transparency[self as usize]) / 100.)
    }

    pub fn surface(self, cx: &App) -> gpui::Background {
        use super::themes::{surface, Surface};
        let kind = match self {
            Self::Canvas => Surface::Canvas,
            Self::Toolbar => Surface::Toolbar,
            _ => Surface::Panel,
        };
        self.tint(surface(kind, cx), cx)
    }
}

pub const DEFAULT_TRANSPARENCY: [u8; 8] = [100, 50, 75, 75, 50, 25, 25, 0];

pub(crate) fn enabled(cx: &App) -> bool {
    cx.try_global::<Wallpaper>()
        .is_some_and(|state| state.image.is_some())
}

pub(crate) fn layer(id: &'static str, radius: gpui::Pixels, cx: &App) -> Option<gpui::Div> {
    let image = cx.global::<Wallpaper>().image.clone()?;
    let options = cx.global::<Wallpaper>().options;
    let fit = if options.wallpaper_fit {
        ObjectFit::Contain
    } else {
        ObjectFit::Cover
    };
    Some(
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .opacity(f32::from(options.wallpaper_strength) / 100.)
            .child(match &cx.global::<Wallpaper>().animation {
                Some(player) if id == "client-wallpaper" && !options.still => {
                    player.clone().into_any_element()
                }
                _ => img(image)
                    .id(id)
                    .size_full()
                    .rounded(radius)
                    .object_fit(fit)
                    .into_any_element(),
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::gif::GifEncoder, Delay, Frame, RgbaImage};

    #[test]
    fn aero_default_copy_override_remove_and_restore() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let catalog = root.join("themes.json");
        let dir = directory(root, AERO);
        let copy = directory(root, "copy");
        assert!(load_theme(&copy, "copy", Change::Restore)
            .unwrap()
            .0
            .is_none());
        copy_theme(&catalog, AERO, "copy").unwrap();
        assert_eq!(fs::read(copy.join("image")).unwrap(), LOOP);
        let original = load_theme(&dir, AERO, Change::Restore).unwrap();
        assert!(original.2.is_some());
        assert_eq!(original.1.wallpaper_strength, 55);
        let mut options = original.1;
        options.still = true;
        themes::write_json(&dir.join("options.json"), &options).unwrap();
        assert!(read_options(&dir).still);
        assert!(!read_options(&copy).still);
        let custom = root.join("custom.png");
        RgbaImage::new(4, 4).save(&custom).unwrap();
        load_theme(&dir, AERO, Change::Replace(custom)).unwrap();
        let restored = load_theme(&dir, AERO, Change::Restore).unwrap();
        assert!(restored.0.is_some() && restored.2.is_none());
        load_theme(&dir, AERO, Change::Remove).unwrap();
        assert!(load_theme(&dir, AERO, Change::Restore).unwrap().0.is_none());
        assert!(load_theme(&copy, "copy", Change::Restore)
            .unwrap()
            .2
            .is_some());
        load_theme(&dir, AERO, Change::Builtin).unwrap();
        assert!(load_theme(&dir, AERO, Change::Restore).unwrap().2.is_some());
    }

    #[test]
    fn legacy_background_moves_once_and_theme_copies_are_independent() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let catalog = root.join("themes.json");
        let first = directory(root, "paper-a3");
        let other = directory(root, "discord");
        let copy = directory(root, "theme-copy");
        let legacy = Options {
            wallpaper_strength: 55,
            wallpaper_fit: true,
            ..Default::default()
        };
        fs::write(root.join("chat-wallpaper"), b"original").unwrap();
        migrate(root, &first, legacy).unwrap();
        migrate(root, &other, legacy).unwrap();
        assert!(!other.join("image").exists());
        assert!(read_options(&other) == Options::default());
        copy_theme(&catalog, "paper-a3", "theme-copy").unwrap();
        assert!(read_options(&copy) == legacy);
        fs::write(copy.join("image"), b"changed").unwrap();
        themes::write_json(&copy.join("options.json"), &Options::default()).unwrap();
        assert!(read_options(&first) == legacy);
        assert_eq!(fs::read(first.join("image")).unwrap(), b"original");
        forget_theme(&catalog, "theme-copy");
        assert!(!copy.exists());
        assert!(first.join("image").exists());
    }

    #[test]
    fn gif_survives_restart_and_failed_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("chat-wallpaper");
        let source = dir.path().join("animation.gif");
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            for delay in [80, 140] {
                encoder
                    .encode_frame(Frame::from_parts(
                        RgbaImage::new(4, 3),
                        0,
                        0,
                        Delay::from_numer_denom_ms(delay, 1),
                    ))
                    .unwrap();
            }
        }
        fs::write(&source, bytes).unwrap();
        update_file(&target, Change::Replace(source.clone())).unwrap();
        fs::write(&source, b"not an image").unwrap();
        assert!(update_file(&target, Change::Replace(source)).is_err());
        let restored = update_file(&target, Change::Restore).unwrap().unwrap();
        assert_eq!(restored.frame_count(), 2);
        assert_eq!(restored.delay(1).numer_denom_ms(), (140, 1));
        update_file(&target, Change::Remove).unwrap();
        assert!(update_file(&target, Change::Restore).unwrap().is_none());
    }
}
