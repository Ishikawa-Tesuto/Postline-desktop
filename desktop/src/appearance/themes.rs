//! Versioned, data-only themes. Import never executes code or loads remote assets.
use super::{AppearancePreferences, Panel, PanelWidths};
use crate::locale::tr;
use gpui::{linear_color_stop, linear_gradient, rgb, App, Background, Global, Hsla, Rgba, Window};
use gpui_component::{Theme, ThemeConfig, ThemeMode};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const FORMAT_VERSION: u32 = 1;
pub(crate) const MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const COLOR_KEYS: [(&str, &str, &str); 16] = [
    ("background", "Фон", "Background"),
    ("panel", "Панели", "Panels"),
    ("text", "Текст", "Text"),
    ("muted", "Вторичный текст", "Secondary text"),
    ("border", "Границы", "Borders"),
    ("highlight", "Наведение", "Hover"),
    ("selection", "Выделение текста", "Text selection"),
    ("accent", "Акцент и ссылки", "Accent and links"),
    ("primary", "Основные кнопки", "Primary buttons"),
    ("primaryText", "Текст кнопок", "Button text"),
    ("online", "В сети", "Online"),
    ("idle", "Нет на месте", "Idle"),
    ("dnd", "Не беспокоить", "Do Not Disturb"),
    ("offline", "Не в сети", "Offline"),
    ("gradient", "Конец градиента", "Gradient end"),
    ("danger", "Ошибки", "Errors"),
];
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Side {
    #[default]
    Left,
    Right,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PanelPositions {
    pub navigation: Side,
    pub members: Side,
    pub friends: Side,
    pub members_visible: Option<bool>,
}
impl Default for PanelPositions {
    fn default() -> Self {
        Self {
            navigation: Side::Left,
            members: Side::Right,
            friends: Side::Left,
            members_visible: None,
        }
    }
}
impl PanelPositions {
    pub fn side(self, panel: Panel) -> Side {
        match panel {
            Panel::Members => self.members,
            Panel::Friends => self.friends,
            _ => self.navigation,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Layout {
    pub widths: PanelWidths,
    pub positions: PanelPositions,
}
impl Layout {
    pub fn current(cx: &App) -> Self {
        let options = cx.global::<AppearancePreferences>().options;
        Self {
            widths: options.panels,
            positions: options.positions,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Geometry {
    pub radius: u8,
    pub large_radius: u8,
    pub font_size: u8,
    pub round_avatars: bool,
    pub presence_radius: u8,
    pub shadows: bool,
    pub gloss: bool,
}
impl Default for Geometry {
    fn default() -> Self {
        Self {
            radius: 0,
            large_radius: 0,
            font_size: 16,
            round_avatars: false,
            presence_radius: 0,
            shadows: false,
            gloss: false,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Palette(pub BTreeMap<String, String>);
impl Palette {
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map(String::as_str).unwrap_or("#000000")
    }
    pub fn color(&self, key: &str) -> Hsla {
        parse_hex(self.get(key)).unwrap_or_else(|| rgb(0).into())
    }
    pub fn set(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Document {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub light: Palette,
    pub dark: Palette,
    pub geometry: Geometry,
    pub layout: Layout,
}
impl Document {
    pub fn palette(&self, dark: bool) -> &Palette {
        if dark {
            &self.dark
        } else {
            &self.light
        }
    }
    pub fn palette_mut(&mut self, dark: bool) -> &mut Palette {
        if dark {
            &mut self.dark
        } else {
            &mut self.light
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.version != FORMAT_VERSION {
            return Err(tr("Неподдерживаемая версия темы", "Unsupported theme version").into());
        }
        if self.id.is_empty()
            || self.id.len() > 96
            || !self
                .id
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'-')
        {
            return Err(tr("Неверный ID темы", "Invalid theme ID").into());
        }
        if self.name.trim().is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
        {
            return Err(tr("Название темы: 1–64 символа", "Theme name: 1–64 characters").into());
        }
        for palette in [&self.light, &self.dark] {
            if palette.0.len() != COLOR_KEYS.len() {
                return Err(tr("Неполная палитра", "Incomplete palette").into());
            }
            for (key, _, _) in COLOR_KEYS {
                if parse_hex(palette.get(key)).is_none() {
                    return Err(format!("{key}: #RRGGBB"));
                }
            }
            if palette
                .0
                .keys()
                .any(|key| !COLOR_KEYS.iter().any(|(known, _, _)| key == known))
            {
                return Err(tr("Неизвестный цветовой токен", "Unknown color token").into());
            }
        }
        let g = &self.geometry;
        if g.radius > 24
            || g.large_radius > 32
            || g.presence_radius > 32
            || !(12..=22).contains(&g.font_size)
        {
            return Err(tr("Неверные размеры элементов", "Invalid geometry").into());
        }
        for panel in Panel::ALL {
            let width = self.layout.widths.get(panel);
            if width < panel.min_width() || width > panel.max_width() {
                return Err(tr("Неверная ширина панели", "Invalid panel width").into());
            }
        }
        Ok(())
    }
    pub fn paper_style(&self) -> bool {
        static PAPER: std::sync::OnceLock<Document> = std::sync::OnceLock::new();
        let paper = PAPER.get_or_init(paper);
        self.light == paper.light && self.dark == paper.dark && self.geometry == paper.geometry
    }
}
pub(crate) fn parse_hex(value: &str) -> Option<Hsla> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    Some(rgb(u32::from_str_radix(hex, 16).ok()?).into())
}
fn palette(values: [&str; 16]) -> Palette {
    Palette(
        COLOR_KEYS
            .into_iter()
            .zip(values)
            .map(|((key, _, _), value)| (key.into(), value.into()))
            .collect(),
    )
}
pub(crate) fn paper() -> Document {
    Document {
        version: 1,
        id: "paper-a3".into(),
        name: "Paper A3".into(),
        light: palette([
            "#f5efe6", "#fbf7ef", "#282027", "#675c62", "#c9b8b0", "#ece1d6", "#c6a9bb", "#5f5157",
            "#282027", "#f5efe6", "#17b26a", "#f0b232", "#ed4245", "#675c62", "#f5efe6", "#e5484d",
        ]),
        dark: palette([
            "#1b181f", "#24202a", "#f2e8dd", "#baaab2", "#544a54", "#36282e", "#78586d", "#daccd2",
            "#f2e8dd", "#1b181f", "#17b26a", "#f0b232", "#ed4245", "#baaab2", "#1b181f", "#e5484d",
        ]),
        geometry: Geometry::default(),
        layout: Layout::default(),
    }
}
pub(crate) fn aero() -> Document {
    Document {
        version: 1,
        id: "frutiger-aero".into(),
        name: "Frutiger Aero".into(),
        light: palette([
            "#e8f8ff", "#f2fcff", "#123449", "#426779", "#92c9dc", "#d4eff6", "#94d1ed", "#0875a8",
            "#0875a8", "#ffffff", "#21a663", "#d59420", "#d9395a", "#738b99", "#b7e8d6", "#d9395a",
        ]),
        dark: palette([
            "#082c43", "#123c53", "#e9faff", "#a5c8d6", "#356d86", "#205671", "#326f94", "#70d6ff",
            "#7bdfff", "#092c40", "#57d795", "#ffc861", "#ff7f97", "#8babb9", "#164c49", "#ff7f97",
        ]),
        geometry: Geometry {
            radius: 10,
            large_radius: 18,
            font_size: 16,
            round_avatars: true,
            presence_radius: 32,
            shadows: true,
            gloss: true,
        },
        layout: Layout::default(),
    }
}
pub(crate) fn builtin(id: &str) -> Option<Document> {
    match id {
        "paper-a3" => Some(paper()),
        "frutiger-aero" => Some(aero()),
        _ => None,
    }
}
static NEXT_ID: AtomicU64 = AtomicU64::new(0);
pub(crate) fn new_id() -> String {
    format!(
        "theme-{:x}-{:x}-{:x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Catalog {
    pub version: u32,
    pub active: String,
    pub themes: Vec<Document>,
}
impl Default for Catalog {
    fn default() -> Self {
        Self {
            version: 1,
            active: "paper-a3".into(),
            themes: Vec::new(),
        }
    }
}
impl Catalog {
    pub fn get(&self, id: &str) -> Option<Document> {
        builtin(id).or_else(|| self.themes.iter().find(|doc| doc.id == id).cloned())
    }
    pub fn put(&mut self, doc: Document) -> Result<(), String> {
        doc.validate()?;
        if builtin(&doc.id).is_some() {
            return Err(tr("Базовые темы неизменяемы", "Built-in themes are immutable").into());
        }
        if let Some(current) = self.themes.iter_mut().find(|current| current.id == doc.id) {
            *current = doc;
        } else {
            if self.themes.len() >= 64 {
                return Err(tr("Лимит тем: 64", "Theme limit: 64").into());
            }
            self.themes.push(doc);
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.themes.len() > 64 {
            return Err(tr("Неверный каталог тем", "Invalid theme catalog").into());
        }
        let mut ids = std::collections::HashSet::new();
        for doc in &self.themes {
            doc.validate()?;
            if builtin(&doc.id).is_some() || !ids.insert(&doc.id) {
                return Err(tr("Повторяющийся ID темы", "Duplicate theme ID").into());
            }
        }
        if self.get(&self.active).is_none() {
            return Err(tr("Активная тема отсутствует", "Active theme missing").into());
        }
        Ok(())
    }
}
pub(crate) struct ThemeLibrary {
    pub catalog: Catalog,
    pub preview: Option<Document>,
    pub preview_mode: Option<ThemeMode>,
    pub pending: bool,
    pub load_error: Option<String>,
    pub path: Option<PathBuf>,
    light: Rc<ThemeConfig>,
    dark: Rc<ThemeConfig>,
    presets: [Document; 2],
}
impl Global for ThemeLibrary {}
impl ThemeLibrary {
    pub fn install(cx: &mut App) {
        let path = dirs::config_dir().map(|dir| dir.join("Postline").join("themes.json"));
        let result = path
            .as_deref()
            .filter(|path| path.exists())
            .map(read_catalog);
        let (catalog, load_error) = match result {
            Some(Ok(catalog)) => (catalog, None),
            Some(Err(error)) => (Catalog::default(), Some(error.to_string())),
            None => (Catalog::default(), None),
        };
        let theme = Theme::global(cx);
        let (light, dark) = (theme.light_theme.clone(), theme.dark_theme.clone());
        cx.set_global(Self {
            catalog,
            load_error,
            path,
            presets: [paper(), aero()],
            preview: None,
            preview_mode: None,
            pending: false,
            light,
            dark,
        });
        Self::apply(None, cx);
    }
    pub fn active(&self) -> Document {
        self.catalog.get(&self.catalog.active).unwrap_or_else(paper)
    }
    pub fn effective_ref(&self) -> &Document {
        self.preview
            .as_ref()
            .unwrap_or_else(|| match self.catalog.active.as_str() {
                "paper-a3" => &self.presets[0],
                "frutiger-aero" => &self.presets[1],
                id => self
                    .catalog
                    .themes
                    .iter()
                    .find(|doc| doc.id == id)
                    .unwrap_or(&self.presets[0]),
            })
    }
    pub fn effective(&self) -> Document {
        self.effective_ref().clone()
    }
    pub fn layout(cx: &App) -> Layout {
        cx.global::<Self>()
            .preview
            .as_ref()
            .map(|doc| doc.layout)
            .unwrap_or_else(|| Layout::current(cx))
    }
    pub fn apply(window: Option<&mut Window>, cx: &mut App) {
        let library = cx.global::<Self>();
        let document = library.effective();
        let mut light = (*library.light).clone();
        let mut dark = (*library.dark).clone();
        if !document.paper_style() {
            light = variant(&light, &document, false);
            dark = variant(&dark, &document, true);
        }
        let mode = library.preview_mode.unwrap_or(Theme::global(cx).mode);
        let theme = Theme::global_mut(cx);
        theme.light_theme = Rc::new(light);
        theme.dark_theme = Rc::new(dark);
        Theme::change(mode, window, cx);
    }
    pub fn end_preview(window: &mut Window, cx: &mut App) {
        let library = cx.global_mut::<Self>();
        library.preview = None;
        library.preview_mode = None;
        Self::apply(Some(window), cx);
        super::apply_window_theme(window, cx);
    }
}
fn variant(base: &ThemeConfig, document: &Document, dark: bool) -> ThemeConfig {
    let mut config = base.clone();
    let p = document.palette(dark);
    let g = &document.geometry;
    config.name = format!("{} · {}", document.id, if dark { "Dark" } else { "Light" }).into();
    config.radius = Some(g.radius.into());
    config.radius_lg = Some(g.large_radius.into());
    config.font_size = Some(g.font_size.into());
    config.shadow = Some(g.shadows);
    let colors = &mut config.colors;
    colors.background = Some(p.get("background").to_owned().into());
    colors.foreground = Some(p.get("text").to_owned().into());
    colors.sidebar = Some(p.get("panel").to_owned().into());
    colors.sidebar_foreground = colors.foreground.clone();
    colors.sidebar_border = Some(p.get("border").to_owned().into());
    colors.popover = colors.sidebar.clone();
    colors.popover_foreground = colors.foreground.clone();
    colors.muted = colors.sidebar.clone();
    colors.muted_foreground = Some(p.get("muted").to_owned().into());
    colors.border = colors.sidebar_border.clone();
    colors.input = colors.border.clone();
    colors.ring = Some(p.get("accent").to_owned().into());
    colors.accent = Some(p.get("highlight").to_owned().into());
    colors.accent_foreground = colors.foreground.clone();
    colors.selection = Some(p.get("selection").to_owned().into());
    colors.caret = colors.foreground.clone();
    colors.link = colors.ring.clone();
    colors.link_hover = colors.link.clone();
    colors.link_active = colors.link.clone();
    colors.list_hover = colors.accent.clone();
    colors.list_active = colors.accent.clone();
    colors.list_active_border = colors.ring.clone();
    colors.secondary = colors.sidebar.clone();
    colors.secondary_foreground = colors.foreground.clone();
    colors.secondary_hover = colors.accent.clone();
    colors.secondary_active = colors.accent.clone();
    colors.primary = Some(p.get("primary").to_owned().into());
    colors.primary_foreground = Some(p.get("primaryText").to_owned().into());
    colors.primary_hover = colors.ring.clone();
    colors.primary_active = colors.ring.clone();
    colors.success = Some(p.get("online").to_owned().into());
    colors.danger = Some(p.get("danger").to_owned().into());
    config
}
#[derive(Clone, Copy)]
pub(crate) enum Surface {
    Canvas,
    Panel,
    Toolbar,
}
pub(crate) fn surface(kind: Surface, cx: &App) -> Background {
    let doc = cx.global::<ThemeLibrary>().effective_ref();
    let p = doc.palette(Theme::global(cx).mode.is_dark());
    match kind {
        Surface::Canvas if p.get("background") != p.get("gradient") => linear_gradient(
            135.,
            linear_color_stop(p.color("background"), 0.),
            linear_color_stop(p.color("gradient"), 1.),
        )
        .into(),
        Surface::Panel | Surface::Toolbar if doc.geometry.gloss => {
            let mut rgba = Rgba::from(p.color("panel"));
            let lift = if matches!(kind, Surface::Toolbar) {
                0.18
            } else {
                0.07
            };
            rgba.r += (1. - rgba.r) * lift;
            rgba.g += (1. - rgba.g) * lift;
            rgba.b += (1. - rgba.b) * lift;
            linear_gradient(
                180.,
                linear_color_stop(rgba, 0.),
                linear_color_stop(p.color("panel"), 1.),
            )
            .into()
        }
        Surface::Canvas => p.color("background").into(),
        _ => p.color("panel").into(),
    }
}
fn read_limited(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(tr(
            "Файл темы больше 4 МиБ",
            "Theme file exceeds 4 MiB",
        )));
    }
    Ok(bytes)
}
pub(crate) fn import_document(path: &Path) -> io::Result<Document> {
    let mut document: Document =
        serde_json::from_slice(&read_limited(path)?).map_err(io::Error::other)?;
    document.validate().map_err(io::Error::other)?;
    document.id = new_id();
    Ok(document)
}
pub(crate) fn read_catalog(path: &Path) -> io::Result<Catalog> {
    let catalog: Catalog =
        serde_json::from_slice(&read_limited(path)?).map_err(io::Error::other)?;
    catalog.validate().map_err(io::Error::other)?;
    Ok(catalog)
}
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::other("Invalid theme path"))?;
    fs::create_dir_all(folder)?;
    let mut pending = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer_pretty(&mut pending, value).map_err(io::Error::other)?;
    pending.flush()?;
    pending.as_file().sync_all()?;
    pending.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    fs::File::open(folder)?.sync_all()?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Column {
    Navigation,
    NavigationHandle,
    Center,
    Members,
    MembersHandle,
}
pub(crate) fn columns(positions: PanelPositions, members: bool) -> Vec<Column> {
    let mut columns = Vec::new();
    if positions.navigation == Side::Left {
        columns.extend([Column::Navigation, Column::NavigationHandle]);
    }
    if members && positions.members == Side::Left {
        columns.extend([Column::Members, Column::MembersHandle]);
    }
    columns.push(Column::Center);
    if members && positions.members == Side::Right {
        columns.extend([Column::MembersHandle, Column::Members]);
    }
    if positions.navigation == Side::Right {
        columns.extend([Column::NavigationHandle, Column::Navigation]);
    }
    columns
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builtins_round_trip_with_geometry_presence_and_both_palettes() {
        for document in [paper(), aero()] {
            document.validate().unwrap();
            let restored: Document =
                serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
            assert_eq!(restored, document);
        }
        assert!(paper().paper_style());
        assert!(!aero().paper_style());
    }
    #[test]
    fn import_rejects_unsupported_or_malformed_documents_without_mutating_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("theme.json");
        let mut cases = Vec::new();
        let mut doc = aero();
        doc.version = 2;
        cases.push(doc);
        let mut doc = aero();
        doc.light.set("text", "javascript:alert(1)".into());
        cases.push(doc);
        let mut doc = aero();
        doc.light.0.remove("text");
        cases.push(doc);
        let mut doc = aero();
        doc.dark.set("unknown", "#ffffff".into());
        cases.push(doc);
        let mut doc = aero();
        doc.geometry.font_size = 255;
        cases.push(doc);
        let mut doc = aero();
        doc.geometry.radius = 25;
        cases.push(doc);
        let mut doc = aero();
        doc.layout.widths = PanelWidths([0, 208, 672, 182]);
        cases.push(doc);
        let mut doc = aero();
        doc.name = "\n".into();
        cases.push(doc);
        for document in cases {
            write_json(&path, &document).unwrap();
            let before = fs::read(&path).unwrap();
            assert!(import_document(&path).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        fs::write(&path, b"{bad json").unwrap();
        assert!(import_document(&path).is_err());
    }
    #[test]
    fn repeated_import_assigns_fresh_identity_and_never_overwrites_builtins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("theme.json");
        let original = aero();
        write_json(&path, &original).unwrap();
        let first = import_document(&path).unwrap();
        let second = import_document(&path).unwrap();
        assert_ne!(first.id, second.id);
        assert_ne!(first.id, original.id);
        assert_eq!(first.light, original.light);
        let mut catalog = Catalog::default();
        assert!(catalog.put(original).is_err());
        catalog.put(first).unwrap();
        catalog.put(second).unwrap();
        assert_eq!(catalog.themes.len(), 2);
    }
    #[test]
    fn catalog_replacement_is_atomic_and_preserves_last_good_file_on_serialization_failure() {
        struct Broken;
        impl Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("test failure"))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("themes.json");
        let mut catalog = Catalog::default();
        let mut document = aero();
        document.id = new_id();
        catalog.put(document.clone()).unwrap();
        catalog.active = document.id;
        write_json(&path, &catalog).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(read_catalog(&path).unwrap().active, catalog.active);
        assert!(write_json(&path, &Broken).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    #[test]
    fn catalog_rejects_duplicate_ids_and_unbounded_input() {
        let mut catalog = Catalog::default();
        let mut doc = aero();
        doc.id = new_id();
        catalog.themes = vec![doc.clone(), doc];
        assert!(catalog.validate().is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.json");
        fs::write(&path, vec![b' '; MAX_BYTES as usize + 1]).unwrap();
        assert!(import_document(&path).is_err());
    }
    #[test]
    fn layout_order_and_handle_direction_follow_all_panel_sides() {
        for navigation in [Side::Left, Side::Right] {
            for members in [Side::Left, Side::Right] {
                let positions = PanelPositions {
                    navigation,
                    members,
                    ..Default::default()
                };
                let slots = columns(positions, true);
                assert_eq!(
                    slots.iter().filter(|slot| **slot == Column::Center).count(),
                    1
                );
                let index = |slot| slots.iter().position(|item| *item == slot).unwrap();
                assert_eq!(
                    index(Column::Navigation) < index(Column::Center),
                    navigation == Side::Left
                );
                assert_eq!(
                    index(Column::Members) < index(Column::Center),
                    members == Side::Left
                );
                assert_eq!(positions.side(Panel::Channels), navigation);
                assert_eq!(positions.side(Panel::Members), members);
                assert!(!columns(positions, false).contains(&Column::Members));
            }
        }
    }
    #[test]
    fn variant_preserves_base_paper_and_maps_custom_semantic_colors() {
        let base = ThemeConfig::default();
        let document = aero();
        let config = variant(&base, &document, true);
        assert_eq!(config.radius, Some(10));
        assert_eq!(config.radius_lg, Some(18));
        assert_eq!(config.shadow, Some(true));
        assert_eq!(
            config.colors.background.as_ref().map(|value|value.to_string()),
            Some(document.dark.get("background").to_owned())
        );
        assert_eq!(
            config.colors.primary.as_ref().map(|value|value.to_string()),
            Some(document.dark.get("primary").to_owned())
        );
        assert_eq!(
            config.colors.danger.as_ref().map(|value|value.to_string()),
            Some(document.dark.get("danger").to_owned())
        );
        assert!(base.radius.is_none());
    }
}
