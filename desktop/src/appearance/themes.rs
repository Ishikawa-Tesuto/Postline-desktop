//! Versioned, data-only themes. Import never executes code or loads remote assets.
use super::{AppearancePreferences, Panel, PanelWidths};
use crate::locale::tr;
use gpui::{linear_color_stop, linear_gradient, rgb, App, Background, Global, Hsla, Rgba, Window};
use gpui_component::{Theme, ThemeConfig};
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

mod presets;
pub(crate) mod aero;
pub(crate) mod bash;
mod conversation;
pub(crate) use conversation::ConversationDesign;

pub(crate) const FORMAT_VERSION: u32 = 1;
pub(crate) const MAX_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const COLOR_KEYS: [(&str, &str); 16] = [
    ("background", "themes.colors.background"),
    ("panel", "themes.colors.panels"),
    ("text", "themes.colors.text"),
    ("muted", "themes.colors.secondary_text"),
    ("border", "themes.colors.borders"),
    ("highlight", "themes.colors.hover"),
    ("selection", "themes.colors.text_selection"),
    ("accent", "themes.colors.accent_and_links"),
    ("primary", "themes.colors.primary_buttons"),
    ("primaryText", "themes.colors.button_text"),
    ("online", "common.online"),
    ("idle", "themes.colors.idle"),
    ("dnd", "themes.colors.do_not_disturb"),
    ("offline", "common.offline"),
    ("gradient", "themes.colors.gradient_end"),
    ("danger", "themes.colors.errors"),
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
    pub fn members_at_width(self, viewport_width: f32) -> bool {
        self.members_visible.unwrap_or(viewport_width >= 780.0)
    }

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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MessageStyle {
    #[default]
    Inline,
    Bubbles,
}
impl MessageStyle {
    pub fn is_inline(&self) -> bool { *self == Self::Inline }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Geometry {
    #[serde(default, skip_serializing_if = "MessageStyle::is_inline")]
    pub message_style: MessageStyle,
    #[serde(default)]
    pub design: ConversationDesign,
    pub radius: u8,
    pub large_radius: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_radius: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_radius: Option<u8>,
    pub font_size: u8,
    pub round_avatars: bool,
    pub presence_radius: u8,
    pub shadows: bool,
    pub gloss: bool,
}
impl Geometry {
    pub fn effective_media_radius(&self) -> u8 {
        self.media_radius.unwrap_or(self.radius)
    }
}

/// Media surfaces share a theme radius across the timeline and viewer.
pub(crate) fn media_radius(cx: &App) -> gpui::Pixels {
    gpui::px(f32::from(cx.global::<ThemeLibrary>().effective_ref().geometry.effective_media_radius()))
}

impl Default for Geometry {
    fn default() -> Self {
        Self {
            design: ConversationDesign::Classic,
            message_style: MessageStyle::Inline,
            radius: 0,
            large_radius: 0,
            media_radius: None,
            frame_radius: None,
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
/// Component-level overrides are optional so existing v1 themes keep working.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PopupPalette {
    pub background: Option<String>,
    pub text: Option<String>,
    pub highlight: Option<String>,
    pub border: Option<String>,
}
impl PopupPalette {
    pub fn values(&self) -> [&Option<String>; 4] {
        [&self.background, &self.text, &self.highlight, &self.border]
    }
    pub fn set(&mut self, index: usize, value: Option<String>) {
        *match index {
            0 => &mut self.background,
            1 => &mut self.text,
            2 => &mut self.highlight,
            _ => &mut self.border,
        } = value;
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PopupAppearance {
    pub radius: Option<u8>,
    pub row_height: u8,
    pub padding: u8,
    pub enter_ms: u16,
    pub exit_ms: u16,
    pub offset: u8,
    pub light: PopupPalette,
    pub dark: PopupPalette,
}
impl Default for PopupAppearance {
    fn default() -> Self {
        Self {
            radius: None,
            row_height: 32,
            padding: 6,
            enter_ms: 120,
            exit_ms: 100,
            offset: 5,
            light: PopupPalette::default(),
            dark: PopupPalette::default(),
        }
    }
}
impl PopupAppearance {
    fn validate(&self) -> Result<(), String> {
        if self.radius.is_some_and(|v| v > 32)
            || !(24..=48).contains(&self.row_height)
            || self.padding > 16
            || self.enter_ms > 300
            || self.exit_ms > 300
            || self.offset > 16
        {
            return Err(tr("themes.invalid_menu_geometry_or_animation").into());
        }
        for value in self
            .light
            .values()
            .into_iter()
            .chain(self.dark.values())
            .flatten()
        {
            if parse_hex(value).is_none() {
                return Err(tr("themes.menu_color_must_use_rrggbb").into());
            }
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ControlPalette {
    pub background: Option<String>,
    pub text: Option<String>,
    pub highlight: Option<String>,
    pub border: Option<String>,
    pub pressed: Option<String>,
    pub disabled_background: Option<String>,
    pub disabled_text: Option<String>,
}
impl ControlPalette {
    pub fn values(&self) -> [&Option<String>; 7] {
        [
            &self.background,
            &self.text,
            &self.highlight,
            &self.border,
            &self.pressed,
            &self.disabled_background,
            &self.disabled_text,
        ]
    }
    pub fn set(&mut self, index: usize, value: Option<String>) {
        *match index {
            0 => &mut self.background,
            1 => &mut self.text,
            2 => &mut self.highlight,
            3 => &mut self.border,
            4 => &mut self.pressed,
            5 => &mut self.disabled_background,
            _ => &mut self.disabled_text,
        } = value;
    }
}
/// Geometry and secondary control colors shared by buttons, fields and toggles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ControlAppearance {
    pub radius: Option<u8>,
    pub height: u8,
    pub row_height: u8,
    pub padding: u8,
    pub light: ControlPalette,
    pub dark: ControlPalette,
}
impl Default for ControlAppearance {
    fn default() -> Self {
        Self {
            radius: None,
            height: 32,
            row_height: 36,
            padding: 12,
            light: ControlPalette::default(),
            dark: ControlPalette::default(),
        }
    }
}
impl ControlAppearance {
    fn validate(&self) -> Result<(), String> {
        if self.radius.is_some_and(|v| v > 24)
            || !(28..=44).contains(&self.height)
            || !(32..=52).contains(&self.row_height)
            || self.padding > 20
        {
            return Err(tr("themes.invalid_control_geometry").into());
        }
        for color in self
            .light
            .values()
            .into_iter()
            .chain(self.dark.values())
            .flatten()
        {
            if parse_hex(color).is_none() {
                return Err(tr("themes.control_color_must_use_rrggbb").into());
            }
        }
        Ok(())
    }
}
/// Optional per-mode surface colors. Missing values inherit the base palette.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SurfacePalette {
    pub panel_start: Option<String>,
    pub panel_end: Option<String>,
    pub toolbar_start: Option<String>,
    pub toolbar_end: Option<String>,
}
impl SurfacePalette {
    pub fn values(&self) -> [&Option<String>; 4] {
        [&self.panel_start, &self.panel_end, &self.toolbar_start, &self.toolbar_end]
    }
    pub fn set(&mut self, index: usize, value: Option<String>) {
        *match index {
            0 => &mut self.panel_start,
            1 => &mut self.panel_end,
            2 => &mut self.toolbar_start,
            _ => &mut self.toolbar_end,
        } = value;
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SurfaceAppearance {
    pub canvas_angle: u16,
    pub panel_angle: u16,
    pub toolbar_angle: u16,
    pub panel_lift: Option<u8>,
    pub toolbar_lift: Option<u8>,
    pub light: SurfacePalette,
    pub dark: SurfacePalette,
}
impl Default for SurfaceAppearance {
    fn default() -> Self {
        Self {
            canvas_angle: 135, panel_angle: 180, toolbar_angle: 180,
            panel_lift: None, toolbar_lift: None,
            light: SurfacePalette::default(), dark: SurfacePalette::default(),
        }
    }
}
impl SurfaceAppearance {
    pub fn lift(&self, toolbar: bool, gloss: bool) -> u8 {
        if toolbar { self.toolbar_lift.unwrap_or(if gloss { 18 } else { 0 }) }
        else { self.panel_lift.unwrap_or(if gloss { 7 } else { 0 }) }
    }
    fn validate(&self) -> Result<(), String> {
        if [self.canvas_angle, self.panel_angle, self.toolbar_angle].into_iter().any(|v| v > 360)
            || [self.panel_lift, self.toolbar_lift].into_iter().flatten().any(|v| v > 100) {
            return Err(tr("themes.invalid_surface_parameters").into());
        }
        if self.light.values().into_iter().chain(self.dark.values()).flatten().any(|v| parse_hex(v).is_none()) {
            return Err(tr("themes.invalid_surface_color").into());
        }
        Ok(())
    }
}
/// Optional geometry for individual frame types. None retains the previous
/// shared frame / component radius, including for imported version-1 themes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameTarget { Navigation, Members, Dock, VoiceTile, VoiceChat }
impl FrameTarget {
    pub const ALL: [Self; 5] = [Self::Navigation, Self::Members, Self::Dock, Self::VoiceTile, Self::VoiceChat];
    pub fn label(self) -> &'static str {
        tr(match self {
            Self::Navigation => "themes.frame_navigation",
            Self::Members => "themes.frame_members",
            Self::Dock => "themes.frame_dock",
            Self::VoiceTile => "themes.frame_voice_tile",
            Self::VoiceChat => "themes.frame_voice_chat",
        })
    }
    pub fn radius(self, document: &Document) -> u8 {
        let g = &document.geometry;
        let inherited = match self {
            Self::Navigation | Self::Members => g.frame_radius.unwrap_or(0),
            Self::Dock => g.frame_radius.unwrap_or(g.radius),
            Self::VoiceTile => g.radius,
            Self::VoiceChat => g.frame_radius.unwrap_or(g.large_radius),
        };
        document.components.frames.get(self).unwrap_or(inherited)
    }
    pub fn current(self, cx: &App) -> gpui::Pixels {
        gpui::px(f32::from(self.radius(cx.global::<ThemeLibrary>().effective_ref())))
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FrameAppearance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navigation: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub members: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dock: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_tile: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_chat: Option<u8>,
}
impl FrameAppearance {
    pub fn get(&self, target: FrameTarget) -> Option<u8> {
        match target {
            FrameTarget::Navigation => self.navigation,
            FrameTarget::Members => self.members,
            FrameTarget::Dock => self.dock,
            FrameTarget::VoiceTile => self.voice_tile,
            FrameTarget::VoiceChat => self.voice_chat,
        }
    }
    pub fn set(&mut self, target: FrameTarget, radius: Option<u8>) {
        let slot = match target {
            FrameTarget::Navigation => &mut self.navigation,
            FrameTarget::Members => &mut self.members,
            FrameTarget::Dock => &mut self.dock,
            FrameTarget::VoiceTile => &mut self.voice_tile,
            FrameTarget::VoiceChat => &mut self.voice_chat,
        };
        *slot = radius;
    }
    fn is_default(&self) -> bool { *self == Self::default() }
    fn validate(&self) -> Result<(), String> {
        if FrameTarget::ALL.into_iter().any(|target| self.get(target).is_some_and(|radius| radius > 32)) {
            return Err(tr("themes.invalid_geometry").into());
        }
        Ok(())
    }
}
/// Relative duration, not playback FPS. Global and component factors compose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MotionKind { Global, Controls, Switches, Popups, Modals, Panels, Media, Tabs }

impl MotionKind {
    pub const ALL: [Self; 8] = [Self::Global, Self::Controls, Self::Switches,
        Self::Popups, Self::Modals, Self::Panels, Self::Media, Self::Tabs];
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MotionAppearance {
    pub duration_percent: u16,
    pub controls_percent: u16,
    pub switches_percent: u16,
    pub popups_percent: u16,
    pub modals_percent: u16,
    pub panels_percent: u16,
    pub media_percent: u16,
    pub tabs_percent: u16,
}

impl Default for MotionAppearance {
    fn default() -> Self {
        Self { duration_percent: 100, controls_percent: 100, switches_percent: 100,
            popups_percent: 100, modals_percent: 100, panels_percent: 100,
            media_percent: 100, tabs_percent: 100 }
    }
}

impl MotionAppearance {
    fn is_default(&self) -> bool { *self == Self::default() }

    pub fn has_group_adjustments(&self) -> bool {
        MotionKind::ALL.into_iter().any(|kind| kind != MotionKind::Global && self.percent(kind) != 100)
    }

    pub fn percent(&self, kind: MotionKind) -> u16 {
        match kind {
            MotionKind::Global => self.duration_percent,
            MotionKind::Controls => self.controls_percent,
            MotionKind::Switches => self.switches_percent,
            MotionKind::Popups => self.popups_percent,
            MotionKind::Modals => self.modals_percent,
            MotionKind::Panels => self.panels_percent,
            MotionKind::Media => self.media_percent,
            MotionKind::Tabs => self.tabs_percent,
        }
    }

    pub fn set_percent(&mut self, kind: MotionKind, value: u16) {
        let value = value.clamp(50, 200);
        *match kind {
            MotionKind::Global => &mut self.duration_percent,
            MotionKind::Controls => &mut self.controls_percent,
            MotionKind::Switches => &mut self.switches_percent,
            MotionKind::Popups => &mut self.popups_percent,
            MotionKind::Modals => &mut self.modals_percent,
            MotionKind::Panels => &mut self.panels_percent,
            MotionKind::Media => &mut self.media_percent,
            MotionKind::Tabs => &mut self.tabs_percent,
        } = value;
    }

    pub fn duration(&self, kind: MotionKind, base_ms: u64) -> u64 {
        let global = u64::from(self.duration_percent.clamp(50, 200));
        let local = if kind == MotionKind::Global { 100 } else {
            u64::from(self.percent(kind).clamp(50, 200))
        };
        (base_ms.saturating_mul(global).saturating_mul(local).saturating_add(5_000)) / 10_000
    }

    fn validate(&self) -> Result<(), String> {
        if MotionKind::ALL.into_iter().any(|kind| !(50..=200).contains(&self.percent(kind))) {
            return Err(tr("themes.motion.invalid_duration").into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Components {
    pub menu: PopupAppearance,
    pub popover: PopupAppearance,
    pub controls: ControlAppearance,
    #[serde(skip_serializing_if = "surface_defaults")]
    pub surfaces: SurfaceAppearance,
    #[serde(skip_serializing_if = "FrameAppearance::is_default")]
    pub frames: FrameAppearance,
    #[serde(skip_serializing_if = "MotionAppearance::is_default")]
    pub motion: MotionAppearance,
}
fn surface_defaults(style: &SurfaceAppearance) -> bool {
    *style == SurfaceAppearance::default()
}
impl Default for Components {
    fn default() -> Self {
        Self {
            controls: ControlAppearance::default(),
            surfaces: SurfaceAppearance::default(),
            frames: FrameAppearance::default(),
            motion: MotionAppearance::default(),
            menu: PopupAppearance::default(),
            popover: PopupAppearance {
                padding: 16,
                ..PopupAppearance::default()
            },
        }
    }
}
impl Components {
    fn validate(&self) -> Result<(), String> {
        self.menu.validate()?;
        self.popover.validate()?;
        self.controls.validate()?;
        self.surfaces.validate()?;
        self.frames.validate()?;
        self.motion.validate()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Document {
    pub version: u32,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub light: Palette,
    pub dark: Palette,
    pub geometry: Geometry,
    pub layout: Layout,
    #[serde(default)]
    pub components: Components,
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
            return Err(tr("themes.unsupported_theme_version").into());
        }
        if self.id.is_empty()
            || self.id.len() > 96
            || !self
                .id
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'-')
        {
            return Err(tr("themes.invalid_theme_id").into());
        }
        if self.name.trim().is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(char::is_control)
        {
            return Err(tr("themes.theme_name_1_64_characters").into());
        }
        if self.author.chars().count() > 64 || self.description.chars().count() > 240
            || self.author.chars().any(char::is_control)
            || self.description.chars().any(char::is_control)
        {
            return Err(tr("themes.gallery.invalid_metadata").into());
        }
        for palette in [&self.light, &self.dark] {
            if palette.0.len() != COLOR_KEYS.len() {
                return Err(tr("themes.incomplete_palette").into());
            }
            for (key, _) in COLOR_KEYS {
                if parse_hex(palette.get(key)).is_none() {
                    return Err(format!("{key}: #RRGGBB"));
                }
            }
            if palette
                .0
                .keys()
                .any(|key| !COLOR_KEYS.iter().any(|(known, _)| key == known))
            {
                return Err(tr("themes.unknown_color_token").into());
            }
        }
        let g = &self.geometry;
        if g.radius > 24
            || g.large_radius > 32
            || g.media_radius.is_some_and(|radius| radius > 32)
            || g.frame_radius.is_some_and(|radius| radius > 32)
            || g.presence_radius > 32
            || !(12..=22).contains(&g.font_size)
        {
            return Err(tr("themes.invalid_geometry").into());
        }
        for panel in Panel::ALL {
            let width = self.layout.widths.get(panel);
            if width < panel.min_width() || width > panel.max_width() {
                return Err(tr("themes.invalid_panel_width").into());
            }
        }
        self.components.validate()?;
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
            .map(|((key, _), value)| (key.into(), value.into()))
            .collect(),
    )
}
pub(crate) fn paper() -> Document {
    Document {
        version: 1,
        id: "paper-a3".into(),
        name: "Paper A3".into(),
        author: String::new(),
        description: String::new(),
        light: palette([
            "#f5efe6", "#fbf7ef", "#282027", "#675c62", "#c9b8b0", "#ece1d6", "#c6a9bb", "#5f5157",
            "#282027", "#f5efe6", "#17b26a", "#f0b232", "#ed4245", "#675c62", "#f5efe6", "#e5484d",
        ]),
        dark: palette([
            "#1b181f", "#24202a", "#f2e8dd", "#baaab2", "#544a54", "#36282e", "#78586d", "#daccd2",
            "#f2e8dd", "#1b181f", "#17b26a", "#f0b232", "#ed4245", "#baaab2", "#1b181f", "#e5484d",
        ]),
        geometry: Geometry { design: ConversationDesign::Notebook, ..Default::default() },
        layout: Layout::default(),
        components: Components::default(),
    }
}
pub(crate) fn aero() -> Document {
    Document {
        version: 1,
        id: "frutiger-aero".into(),
        name: "Frutiger Aero".into(),
        author: String::new(),
        description: String::new(),
        light: palette([
            "#e8f8ff", "#f2fcff", "#123449", "#426779", "#92c9dc", "#d4eff6", "#94d1ed", "#0875a8",
            "#0875a8", "#ffffff", "#21a663", "#d59420", "#d9395a", "#738b99", "#b7e8d6", "#d9395a",
        ]),
        dark: palette([
            "#082c43", "#123c53", "#e9faff", "#a5c8d6", "#356d86", "#205671", "#326f94", "#70d6ff",
            "#7bdfff", "#092c40", "#57d795", "#ffc861", "#ff7f97", "#8babb9", "#164c49", "#ff7f97",
        ]),
        geometry: Geometry {
            design: ConversationDesign::Glass,
            message_style: MessageStyle::Bubbles,
            radius: 10,
            large_radius: 18,
            media_radius: None,
            frame_radius: None,
            font_size: 16,
            round_avatars: true,
            presence_radius: 32,
            shadows: true,
            gloss: true,
        },
        layout: Layout::default(),
        components: Components::default(),
    }
}
/// One registry shared by catalog validation, the workshop, and the renderer.
/// Built-in documents are allocated once, not reconstructed during rendering.
pub(crate) fn builtins() -> &'static [Document] {
    static BUILTINS: std::sync::OnceLock<Vec<Document>> = std::sync::OnceLock::new();
    BUILTINS.get_or_init(|| {
        let mut documents = vec![paper(), aero()];
        documents.extend(presets::all());
        documents
    }).as_slice()
}
fn builtin_ref(id: &str) -> Option<&'static Document> {
    builtins().iter().find(|document| document.id == id)
}
pub(crate) fn builtin(id: &str) -> Option<Document> {
    builtin_ref(id).cloned()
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
        if builtin_ref(&doc.id).is_some() {
            return Err(tr("themes.built_in_themes_are_immutable").into());
        }
        if let Some(current) = self.themes.iter_mut().find(|current| current.id == doc.id) {
            *current = doc;
        } else {
            if self.themes.len() >= 64 {
                return Err(tr("themes.theme_limit_64").into());
            }
            self.themes.push(doc);
        }
        Ok(())
    }
    /// Remove only custom catalog entries. Active deletion falls back to Paper A3.
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        if builtin_ref(id).is_some() {
            return Err(tr("themes.built_in_themes_are_immutable").into());
        }
        let Some(index) = self.themes.iter().position(|theme| theme.id == id) else {
            return Err(tr("themes.theme_not_found").into());
        };
        self.themes.remove(index);
        if self.active == id {
            self.active = "paper-a3".into();
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.themes.len() > 64 {
            return Err(tr("themes.invalid_theme_catalog").into());
        }
        let mut ids = std::collections::HashSet::new();
        for doc in &self.themes {
            doc.validate()?;
            if builtin_ref(&doc.id).is_some() || !ids.insert(&doc.id) {
                return Err(tr("themes.duplicate_theme_id").into());
            }
        }
        if self.get(&self.active).is_none() {
            return Err(tr("themes.active_theme_missing").into());
        }
        Ok(())
    }
}
/// Immutable, explicit theme context for a local preview subtree. It is not a Global.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PreviewStyle {
    pub document: Rc<Document>,
    pub dark: bool,
}
impl PreviewStyle {
    pub fn new(document: Document, dark: bool) -> Self {
        Self { document: Rc::new(document), dark }
    }
    pub fn color(&self, key: &str) -> Hsla { self.document.palette(self.dark).color(key) }
    pub fn radius(&self) -> gpui::Pixels { gpui::px(f32::from(self.document.geometry.radius)) }
    pub fn font(&self) -> gpui::Pixels { gpui::px(f32::from(self.document.geometry.font_size)) }
    pub fn duration(&self, kind: MotionKind, base: u64) -> u64 { self.document.components.motion.duration(kind, base) }
}

pub(crate) struct ThemeLibrary {
    pub catalog: Catalog,
    pub pending: bool,
    pub load_error: Option<String>,
    pub path: Option<PathBuf>,
    light: Rc<ThemeConfig>,
    dark: Rc<ThemeConfig>,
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
        let id = self.catalog.active.as_str();
        if let Some(document) = builtin_ref(id) {
            return document;
        }
        self.catalog.themes.iter().find(|doc| doc.id == id)
            .unwrap_or(&builtins()[0])
    }
    pub fn effective(&self) -> Document {
        self.effective_ref().clone()
    }
    pub fn layout(cx: &App) -> Layout {
        Layout::current(cx)
    }

    pub fn frame_radius(cx: &App, fallback: gpui::Pixels) -> gpui::Pixels {
        cx.global::<Self>().effective_ref().geometry.frame_radius
            .map_or(fallback, |radius| gpui::px(f32::from(radius)))
    }
    fn apply(window: Option<&mut Window>, cx: &mut App) {
        let library = cx.global::<Self>();
        let document = library.effective();
        let mut light = (*library.light).clone();
        let mut dark = (*library.dark).clone();
        if !document.paper_style() {
            light = variant(&light, &document, false);
            dark = variant(&dark, &document, true);
        }
        let mode = window.as_deref().map_or_else(|| Theme::global(cx).mode, |window| super::window_theme_mode(window, cx));
        let theme = Theme::global_mut(cx);
        theme.light_theme = Rc::new(light);
        theme.dark_theme = Rc::new(dark);
        Theme::change(mode, window, cx);
    }
    /// Called only after committing a saved theme to the catalog.
    pub fn apply_active(window: &mut Window, cx: &mut App) {
        super::wallpaper::activate(cx);
        Self::apply(Some(window), cx);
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
    if g.design == ConversationDesign::Bash {
        config.font_family = Some(bash::FONT.into());
        config.mono_font_family = config.font_family.clone();
    }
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
    surface_for(kind, doc, Theme::global(cx).mode.is_dark())
}

/// Used by the real workspace and the workshop's surface samples alike.
pub(crate) fn surface_colors(kind: Surface, doc: &Document, dark: bool) -> (Hsla, Hsla, u16) {
    let p = doc.palette(dark);
    let style = &doc.components.surfaces;
    if matches!(kind, Surface::Canvas) {
        return (p.color("background"), p.color("gradient"), style.canvas_angle);
    }
    let toolbar = matches!(kind, Surface::Toolbar);
    let overrides = if dark { &style.dark } else { &style.light };
    let (start, end, angle) = if toolbar {
        (&overrides.toolbar_start, &overrides.toolbar_end, style.toolbar_angle)
    } else {
        (&overrides.panel_start, &overrides.panel_end, style.panel_angle)
    };
    let base = p.color("panel");
    let lift = f32::from(style.lift(toolbar, doc.geometry.gloss)) / 100.;
    let lifted = if lift == 0. { base } else {
        let mut rgba = Rgba::from(base);
        rgba.r += (1. - rgba.r) * lift;
        rgba.g += (1. - rgba.g) * lift;
        rgba.b += (1. - rgba.b) * lift;
        rgba.into()
    };
    (start.as_deref().and_then(parse_hex).unwrap_or(lifted),
        end.as_deref().and_then(parse_hex).unwrap_or(base), angle)
}
pub(crate) fn surface_for(kind: Surface, doc: &Document, dark: bool) -> Background {
    let (start, end, angle) = surface_colors(kind, doc, dark);
    if start == end { start.into() } else {
        linear_gradient(f32::from(angle), linear_color_stop(start, 0.), linear_color_stop(end, 1.)).into()
    }
}
fn read_limited(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(tr("themes.theme_file_exceeds_4_mib")));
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
        .ok_or_else(|| io::Error::other(tr("themes.invalid_theme_path")))?;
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
mod motion_appearance_tests {
    use super::*;

    #[test]
    fn defaults_preserve_legacy_theme_and_timings() {
        let doc = paper();
        let json = serde_json::to_value(&doc).unwrap();
        assert!(json["components"].get("motion").is_none());
        let restored: Document = serde_json::from_value(json).unwrap();
        for kind in MotionKind::ALL {
            assert_eq!(restored.components.motion.duration(kind, 180), 180);
            assert_eq!(restored.components.motion.duration(kind, 0), 0);
        }
    }

    #[test]
    fn factors_compose_and_round_trip() {
        let mut doc = paper();
        doc.components.motion.set_percent(MotionKind::Global, 150);
        doc.components.motion.set_percent(MotionKind::Media, 50);
        assert_eq!(doc.components.motion.duration(MotionKind::Media, 200), 150);
        assert_eq!(doc.components.motion.duration(MotionKind::Panels, 180), 270);
        assert_eq!(doc.components.motion.duration(MotionKind::Global, 100), 150);
        doc.validate().unwrap();
        let restored: Document = serde_json::from_value(serde_json::to_value(&doc).unwrap()).unwrap();
        assert_eq!(restored, doc);
        doc.components.motion.media_percent = 201;
        assert!(doc.validate().is_err());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn deleting_custom_themes_keeps_the_catalog_valid_and_protects_presets() {
        let mut catalog = Catalog::default();
        let mut custom = aero();
        custom.id = "custom-test".into();
        catalog.put(custom.clone()).unwrap();
        catalog.active = custom.id.clone();
        let before = serde_json::to_value(&catalog).unwrap();
        assert!(catalog.remove("paper-a3").is_err());
        assert!(catalog.remove("missing").is_err());
        assert_eq!(serde_json::to_value(&catalog).unwrap(), before);
        catalog.remove(&custom.id).unwrap();
        assert_eq!(catalog.active, "paper-a3");
        assert!(catalog.themes.is_empty());
        catalog.validate().unwrap();
        catalog.put(custom.clone()).unwrap();
        catalog.active = "frutiger-aero".into();
        catalog.remove(&custom.id).unwrap();
        assert_eq!(catalog.active, "frutiger-aero");
    }

    use super::*;
    #[test]
    fn message_style_round_trips_and_legacy_themes_default_to_inline() {
        let mut document = paper();
        let legacy = serde_json::to_value(&document).unwrap();
        assert!(legacy["geometry"].get("messageStyle").is_none());
        let restored: Document = serde_json::from_value(legacy).unwrap();
        assert_eq!(restored.geometry.message_style, MessageStyle::Inline);

        document.geometry.message_style = MessageStyle::Bubbles;
        let restored: Document = serde_json::from_value(serde_json::to_value(&document).unwrap()).unwrap();
        assert_eq!(restored.geometry.message_style, MessageStyle::Bubbles);
        assert_eq!(restored.geometry.radius, 0);
    }

    #[test]
    fn surface_defaults_preserve_legacy_themes_and_overrides_round_trip() {
        let mut legacy: Document = serde_json::from_value(serde_json::to_value(aero()).unwrap()).unwrap();
        assert_eq!(legacy.components.surfaces, SurfaceAppearance::default());
        assert_eq!(legacy.components.surfaces.lift(false, true), 7);
        assert_eq!(legacy.components.surfaces.lift(true, true), 18);
        assert_eq!(paper().components.surfaces.lift(true, false), 0);
        legacy.components.surfaces.toolbar_lift = Some(0);
        legacy.components.surfaces.dark.toolbar_start = Some("#123456".into());
        legacy.components.surfaces.toolbar_angle = 90;
        let (start, _, angle) = surface_colors(Surface::Toolbar, &legacy, true);
        assert_eq!(start, parse_hex("#123456").unwrap());
        assert_eq!(angle, 90);
        assert_eq!(legacy.components.surfaces.lift(true, true), 0);
        assert!(legacy.validate().is_ok());
        let restored: Document = serde_json::from_slice(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(restored, legacy);
        legacy.components.surfaces.canvas_angle = 361;
        assert!(legacy.validate().is_err());
        legacy.components.surfaces.canvas_angle = 135;
        legacy.components.surfaces.panel_lift = Some(101);
        assert!(legacy.validate().is_err());
        legacy.components.surfaces.panel_lift = None;
        legacy.components.surfaces.light.panel_end = Some("invalid".into());
        assert!(legacy.validate().is_err());
    }
    #[test]
    fn previous_component_themes_inherit_controls_and_validate_control_overrides() {
        let mut previous = serde_json::to_value(aero()).unwrap();
        previous["components"]
            .as_object_mut()
            .unwrap()
            .remove("controls");
        let mut doc: Document = serde_json::from_value(previous).unwrap();
        assert_eq!(doc.components.controls, ControlAppearance::default());
        doc.components.controls.height = 44;
        doc.components.controls.dark.pressed = Some("#123456".into());
        doc.components.controls.light.disabled_text = Some("#654321".into());
        doc.validate().unwrap();
        let restored: Document =
            serde_json::from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap();
        assert_eq!(doc, restored);
        doc.components.controls.height = 27;
        assert!(doc.validate().is_err());
        doc.components.controls.height = 44;
        doc.components.controls.radius = Some(25);
        assert!(doc.validate().is_err());
        doc.components.controls.radius = None;
        doc.components.controls.dark.pressed = Some("red".into());
        assert!(doc.validate().is_err());
    }
    #[test]
    fn legacy_themes_inherit_component_defaults_and_overrides_round_trip() {
        let mut legacy = serde_json::to_value(aero()).unwrap();
        legacy.as_object_mut().unwrap().remove("components");
        let mut doc: Document = serde_json::from_value(legacy).unwrap();
        assert_eq!(doc.components, Components::default());
        doc.components.menu.radius = Some(3);
        doc.components.menu.enter_ms = 0;
        doc.components.menu.dark.background = Some("#123456".into());
        doc.components.popover.light.text = Some("#445566".into());
        doc.validate().unwrap();
        let restored: Document =
            serde_json::from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap();
        assert_eq!(restored, doc);
        doc.components.menu.row_height = 0;
        assert!(doc.validate().is_err());
        doc.components.menu.row_height = 32;
        doc.components.popover.light.text = Some("url(javascript:test)".into());
        assert!(doc.validate().is_err());
    }
    #[test]
    fn builtins_round_trip_with_geometry_presence_and_both_palettes() {
        for document in builtins() {
            document.validate().unwrap();
            let restored: Document =
                serde_json::from_slice(&serde_json::to_vec(document).unwrap()).unwrap();
            assert_eq!(&restored, document);
        }
        assert!(paper().paper_style());
        assert!(!aero().paper_style());
    }
    #[test]
    fn each_design_has_one_builtin_with_its_recommended_style() {
        for design in ConversationDesign::ALL {
            let mut matching = builtins().iter().filter(|doc| doc.geometry.design == design);
            let doc = matching.next().expect("missing built-in design");
            assert!(matching.next().is_none());
            assert_eq!(doc.geometry.message_style, design.default_message_style());
        }
    }

    #[test]
    fn older_themes_keep_their_message_style_without_a_design_field() {
        let mut data = serde_json::to_value(aero()).unwrap();
        data["geometry"].as_object_mut().unwrap().remove("design").unwrap();
        let restored: Document = serde_json::from_value(data).unwrap();
        assert_eq!(restored.geometry.design, ConversationDesign::Classic);
        assert_eq!(restored.geometry.message_style, MessageStyle::Bubbles);
    }

    #[test]
    fn all_builtin_ids_are_unique_and_immutable_and_can_be_reactivated() {
        let mut ids = std::collections::HashSet::new();
        let mut catalog = Catalog::default();
        assert_eq!(builtins().len(), ConversationDesign::ALL.len());
        assert_eq!(builtins()[0], paper());
        assert_eq!(builtins()[1], aero());
        for document in builtins() {
            assert!(ids.insert(document.id.as_str()));
            assert_eq!(builtin(&document.id).as_ref(), Some(document));
            assert!(catalog.put(document.clone()).is_err());
            assert!(catalog.remove(&document.id).is_err());
            catalog.active = document.id.clone();
            catalog.validate().unwrap();
            let restored: Catalog = serde_json::from_slice(&serde_json::to_vec(&catalog).unwrap()).unwrap();
            restored.validate().unwrap();
            assert_eq!(restored.get(&restored.active).as_ref(), Some(document));
            assert!(restored.themes.is_empty());
        }
        assert!(builtin("unknown-preset").is_none());
        assert_eq!(builtin("discord").unwrap().name, "Discord");
    }

    #[test]
    fn effective_theme_resolves_only_saved_catalog_documents() {
        let mut library = ThemeLibrary {
            catalog: Catalog::default(),
            pending: false,
            load_error: None,
            path: None,
            light: Rc::new(ThemeConfig::default()),
            dark: Rc::new(ThemeConfig::default()),
        };
        for document in builtins() {
            library.catalog.active = document.id.clone();
            assert!(std::ptr::eq(library.effective_ref(), document));
            assert_eq!(library.active(), *document);
        }
        let mut custom = aero();
        custom.id = "custom-registry-test".into();
        library.catalog.put(custom.clone()).unwrap();
        library.catalog.active = custom.id.clone();
        assert_eq!(library.effective_ref(), &custom);
        let mut draft = custom.clone();
        draft.geometry.radius = 24;
        draft.layout.positions.navigation = Side::Right;
        assert_ne!(draft, custom);
        assert_eq!(library.effective_ref(), &custom);
        library.catalog.active = "missing".into();
        assert_eq!(library.effective_ref(), &paper());
    }

    #[test]
    fn bash_uses_monospace_in_both_modes_without_changing_other_themes() {
        let base = ThemeConfig::default();
        let bash_doc = builtin("bash").unwrap();
        assert_eq!(bash_doc.dark.get("background"), "#000000");
        assert_eq!(bash_doc.dark.get("panel"), "#060606");
        assert_eq!(bash_doc.dark.get("border"), "#293138");
        let terminal = builtin("amber-terminal").unwrap();
        for dark in [false, true] {
            let config = variant(&base, &bash_doc, dark);
            assert_eq!(config.font_family, Some(bash::FONT.into()));
            assert_eq!(config.font_family, config.mono_font_family);
            assert_eq!(variant(&base, &terminal, dark).font_family, base.font_family);
        }
    }

    #[test]
    fn new_presets_use_device_layout_defaults_and_map_both_modes() {
        let base = ThemeConfig::default();
        for document in &builtins()[2..] {
            assert_eq!(document.layout, Layout::default());
            assert!(!document.paper_style());
            for dark in [false, true] {
                let config = variant(&base, document, dark);
                assert_eq!(config.radius, Some(document.geometry.radius.into()));
                assert_eq!(config.radius_lg, Some(document.geometry.large_radius.into()));
                assert_eq!(config.colors.background.as_ref().map(ToString::to_string),
                    Some(document.palette(dark).get("background").to_owned()));
                assert_eq!(config.colors.primary.as_ref().map(ToString::to_string),
                    Some(document.palette(dark).get("primary").to_owned()));
            }
        }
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
            config
                .colors
                .background
                .as_ref()
                .map(|value| value.to_string()),
            Some(document.dark.get("background").to_owned())
        );
        assert_eq!(
            config
                .colors
                .primary
                .as_ref()
                .map(|value| value.to_string()),
            Some(document.dark.get("primary").to_owned())
        );
        assert_eq!(
            config.colors.danger.as_ref().map(|value| value.to_string()),
            Some(document.dark.get("danger").to_owned())
        );
        assert!(base.radius.is_none());
    }
    #[test]
    fn frame_targets_inherit_independently_and_round_trip() {
        let mut doc = aero();
        assert_eq!(FrameTarget::Dock.radius(&doc), doc.geometry.radius);
        assert_eq!(FrameTarget::VoiceChat.radius(&doc), doc.geometry.large_radius);
        doc.geometry.frame_radius = Some(14);
        assert_eq!(FrameTarget::Dock.radius(&doc), 14);
        doc.components.frames.set(FrameTarget::Dock, Some(0));
        assert_eq!(FrameTarget::Dock.radius(&doc), 0);
        assert_eq!(FrameTarget::VoiceChat.radius(&doc), 14);
        assert_eq!(FrameTarget::VoiceTile.radius(&doc), doc.geometry.radius);
        let encoded = serde_json::to_string(&doc).unwrap();
        let decoded: Document = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.components.frames, doc.components.frames);
        doc.components.frames.set(FrameTarget::Dock, None);
        assert_eq!(FrameTarget::Dock.radius(&doc), 14);
        doc.components.frames.set(FrameTarget::Dock, Some(33));
        assert!(doc.validate().is_err());
        assert!(FrameTarget::ALL.into_iter().all(|target| target.radius(&paper()) == 0));
    }

}

#[cfg(test)]
mod media_geometry_tests {
    use super::*;

    #[test]
    fn media_radius_inherits_and_preserves_square_paper() {
        let mut geometry = Geometry::default();
        assert_eq!(geometry.effective_media_radius(), 0);
        geometry.radius = 12;
        assert_eq!(geometry.effective_media_radius(), 12);
        geometry.media_radius = Some(0);
        assert_eq!(geometry.effective_media_radius(), 0);
        geometry.media_radius = Some(24);
        assert_eq!(geometry.effective_media_radius(), 24);
        let json = serde_json::to_value(&geometry).unwrap();
        assert_eq!(serde_json::from_value::<Geometry>(json).unwrap(), geometry);
        geometry.media_radius = None;
        let json = serde_json::to_value(&geometry).unwrap();
        assert!(json.get("mediaRadius").is_none());
        assert_eq!(serde_json::from_value::<Geometry>(json).unwrap(), geometry);
    }
}
