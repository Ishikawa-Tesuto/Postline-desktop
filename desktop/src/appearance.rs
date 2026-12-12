mod color;
pub(crate) mod layout;
pub(crate) mod themes;
pub(crate) use color::{owner_accent, Hsv};
mod presence;
pub(crate) use presence::{presence_style, PresenceStyle, ThemeOverrides};

use crate::locale::tr;
use crate::locale::Language;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{App, Global, Window};
use gpui_component::{Theme, ThemeConfig, ThemeMode};
use serde::{Deserialize, Serialize};

pub const PRODUCT_NAME: &str = "Postline";
const ACCENT_LIGHT: &str = "#5f5157";
const ACCENT_DARK: &str = "#daccd2";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub(crate) const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::System => tr("themes.system"),
            Self::Light => tr("themes.light"),
            Self::Dark => tr("themes.dark"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn parse(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|item| item.key() == value.trim())
            .unwrap_or_default()
    }
}

pub(crate) mod wallpaper;

pub(crate) struct AppearancePreferences {
    pub(crate) choice: ThemeChoice,
    pub(crate) options: ClientOptions,
    pub(crate) save_error: bool,
    path: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClientOptions {
    pub(crate) language: Language,
    pub(crate) animate_modals: bool,
    pub(crate) enter_sends: bool,
    pub(crate) chat_tabs: bool,
    pub(crate) wallpaper_strength: u8,
    pub(crate) wallpaper_fit: bool,
    pub(crate) transparency: [u8; 8],
    pub(crate) panels: PanelWidths,
    pub(crate) positions: themes::PanelPositions,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Panel {
    Channels,
    Conversations,
    Friends,
    Members,
}

impl Panel {
    pub(crate) const ALL: [Self; 4] = [
        Self::Channels,
        Self::Conversations,
        Self::Friends,
        Self::Members,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Channels => "panel_channels",
            Self::Conversations => "panel_conversations",
            Self::Friends => "panel_friends",
            Self::Members => "panel_members",
        }
    }

    pub(crate) fn min_width(self) -> f32 {
        match self {
            Self::Friends => 280.0,
            Self::Members => 148.0,
            _ => 140.0,
        }
    }

    pub(crate) fn max_width(self) -> f32 {
        if self == Self::Friends {
            1100.0
        } else {
            420.0
        }
    }

    pub(crate) fn clamp(self, width: f32, available: f32) -> f32 {
        let max = available.min(self.max_width());
        width.clamp(self.min_width().min(max), max)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PanelWidths([u16; 4]);

impl Default for PanelWidths {
    fn default() -> Self {
        Self([190, 208, 672, 182])
    }
}

impl PanelWidths {
    pub(crate) fn get(self, panel: Panel) -> f32 {
        self.0[panel as usize].into()
    }

    pub(crate) fn set(&mut self, panel: Panel, width: f32) {
        self.0[panel as usize] = panel.clamp(width.round(), panel.max_width()) as u16;
    }
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            language: Language::DEFAULT,
            animate_modals: true,
            enter_sends: true,
            chat_tabs: false,
            wallpaper_strength: 25,
            wallpaper_fit: false,
            transparency: wallpaper::DEFAULT_TRANSPARENCY,
            panels: PanelWidths::default(),
            positions: themes::PanelPositions::default(),
        }
    }
}

impl ClientOptions {
    fn parse<'a>(lines: impl Iterator<Item = &'a str>) -> Self {
        let mut options = Self::default();
        for line in lines {
            match line.trim() {
                "animate_modals=false" => options.animate_modals = false,
                "enter_sends=false" => options.enter_sends = false,
                "chat_tabs=true" => options.chat_tabs = true,
                line => {
                    let Some((key, value)) = line.split_once('=') else {
                        continue;
                    };
                    if key == "language" {
                        options.language = Language::from_tag(value).unwrap_or_default();
                        continue;
                    }
                    if let Some(region) = wallpaper::Region::ALL.into_iter().find(|region| region.key() == key) {
                        if let Ok(percent @ (0 | 25 | 50 | 75 | 100)) = value.parse::<u8>() {
                            options.transparency[region as usize] = percent;
                        }
                        continue;
                    }
                    match (key, value) {
                        ("wallpaper_strength", value) => {
                            if let Ok(strength @ (10 | 25 | 40 | 55 | 75 | 100)) = value.parse::<u8>() {
                                options.wallpaper_strength = strength;
                            }
                            continue;
                        }
                        ("wallpaper_fit", "true") => {
                            options.wallpaper_fit = true;
                            continue;
                        }
                        ("navigation_side", "right") => {
                            options.positions.navigation = themes::Side::Right;
                            continue;
                        }
                        ("members_side", "left") => {
                            options.positions.members = themes::Side::Left;
                            continue;
                        }
                        ("friends_side", "right") => {
                            options.positions.friends = themes::Side::Right;
                            continue;
                        }
                        ("members_visible", "true") => {
                            options.positions.members_visible = Some(true);
                            continue;
                        }
                        ("members_visible", "false") => {
                            options.positions.members_visible = Some(false);
                            continue;
                        }
                        _ => {}
                    }
                    let Some(panel) = Panel::ALL.into_iter().find(|panel| panel.key() == key)
                    else {
                        continue;
                    };
                    if let Ok(width) = value.parse::<u16>() {
                        options.panels.set(panel, width.into());
                    }
                }
            }
        }
        options
    }
}

impl Global for AppearancePreferences {}

impl AppearancePreferences {
    pub(crate) fn set(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
        let preferences = cx.global_mut::<Self>();
        preferences.choice = choice;
        preferences.save();
        apply_window_theme(window, cx);
    }

    pub(crate) fn set_options(cx: &mut App, update: impl FnOnce(&mut ClientOptions)) {
        let preferences = cx.global_mut::<Self>();
        update(&mut preferences.options);
        preferences.save();
    }

    fn save(&mut self) {
        self.save_error = self
            .path
            .as_deref()
            .is_none_or(|path| save_preferences(path, self.choice, self.options).is_err());
    }
}

fn save_preferences(path: &Path, choice: ThemeChoice, options: ClientOptions) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    fs::create_dir_all(parent)?;
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    writeln!(pending, "{}", choice.key())?;
    writeln!(pending, "language={}", options.language.key())?;
    writeln!(pending, "animate_modals={}", options.animate_modals)?;
    writeln!(pending, "enter_sends={}", options.enter_sends)?;
    writeln!(pending, "chat_tabs={}", options.chat_tabs)?;
    writeln!(pending, "wallpaper_strength={}", options.wallpaper_strength)?;
    writeln!(pending, "wallpaper_fit={}", options.wallpaper_fit)?;
    for region in wallpaper::Region::ALL {
        writeln!(pending, "{}={}", region.key(), options.transparency[region as usize])?;
    }
    for panel in Panel::ALL {
        writeln!(pending, "{}={}", panel.key(), options.panels.get(panel))?;
    }
    writeln!(
        pending,
        "navigation_side={}",
        if options.positions.navigation == themes::Side::Left {
            "left"
        } else {
            "right"
        }
    )?;
    writeln!(
        pending,
        "members_side={}",
        if options.positions.members == themes::Side::Left {
            "left"
        } else {
            "right"
        }
    )?;
    writeln!(
        pending,
        "friends_side={}",
        if options.positions.friends == themes::Side::Left {
            "left"
        } else {
            "right"
        }
    )?;
    writeln!(
        pending,
        "members_visible={}",
        options
            .positions
            .members_visible
            .map(|visible| visible.to_string())
            .unwrap_or_else(|| "auto".into())
    )?;
    pending
        .persist(path)
        .map(|_| ())
        .map_err(|error| error.error)
}

pub(crate) fn window_theme_mode(window: &Window, cx: &App) -> ThemeMode {
    match cx.global::<AppearancePreferences>().choice {
        ThemeChoice::System => window.appearance().into(),
        ThemeChoice::Light => ThemeMode::Light,
        ThemeChoice::Dark => ThemeMode::Dark,
    }
}
pub(crate) fn apply_window_theme(window: &mut Window, cx: &mut App) {
    let mode = window_theme_mode(window, cx);
    Theme::change(mode, Some(window), cx);
}

struct PaperPalette {
    paper: &'static str,
    panel: &'static str,
    ink: &'static str,
    muted: &'static str,
    line: &'static str,
    highlight: &'static str,
    selection: &'static str,
    focus: &'static str,
}

pub(crate) fn activate_saved_language() {
    let saved = dirs::config_dir()
        .and_then(|dir| fs::read_to_string(dir.join("Postline").join("appearance")).ok())
        .unwrap_or_default();
    let options = ClientOptions::parse(saved.trim().lines().skip(1));
    crate::locale::activate_language(options.language);
}

pub fn install_paper_a3(cx: &mut App) {
    let overrides = dirs::config_dir()
        .map(|dir| dir.join("Postline").join("theme-overrides.json"))
        .map(|path| ThemeOverrides::load(&path))
        .unwrap_or_default();
    cx.set_global(overrides);
    let theme = Theme::global_mut(cx);
    let mode = theme.mode;
    theme.light_theme = Rc::new(paper_variant(
        &theme.light_theme,
        PaperPalette {
            paper: "#f5efe6",
            panel: "#fbf7ef",
            ink: "#282027",
            muted: "#675c62",
            line: "#c9b8b0",
            highlight: "#ece1d6",
            selection: "#c6a9bb",
            focus: ACCENT_LIGHT,
        },
    ));
    theme.dark_theme = Rc::new(paper_variant(
        &theme.dark_theme,
        PaperPalette {
            paper: "#1b181f",
            panel: "#24202a",
            ink: "#f2e8dd",
            muted: "#baaab2",
            line: "#544a54",
            highlight: "#36282e",
            selection: "#78586d",
            focus: ACCENT_DARK,
        },
    ));
    Theme::change(mode, None, cx);
    let path = dirs::config_dir().map(|dir| dir.join("Postline").join("appearance"));
    let saved = path
        .as_deref()
        .and_then(|path| fs::read_to_string(path).ok())
        .unwrap_or_default();
    let mut lines = saved.trim().lines();
    let choice = lines.next().map(ThemeChoice::parse).unwrap_or_default();
    let options = ClientOptions::parse(lines);
    crate::locale::activate_language(options.language);
    cx.set_global(AppearancePreferences {
        choice,
        options,
        path,
        save_error: false,
    });
    themes::ThemeLibrary::install(cx);
    wallpaper::install(cx);
}

fn paper_variant(base: &ThemeConfig, palette: PaperPalette) -> ThemeConfig {
    let mut config = base.clone();
    config.name = if config.mode.is_dark() {
        "Paper A3 Dark"
    } else {
        "Paper A3 Light"
    }
    .into();
    config.radius = Some(0);
    config.radius_lg = Some(0);
    config.shadow = Some(false);
    let colors = &mut config.colors;
    colors.background = Some(palette.paper.into());
    colors.foreground = Some(palette.ink.into());
    colors.accent = Some(palette.highlight.into());
    colors.accent_foreground = Some(palette.ink.into());
    colors.popover = Some(palette.panel.into());
    colors.popover_foreground = Some(palette.ink.into());
    colors.selection = Some(palette.selection.into());
    colors.muted_foreground = Some(palette.muted.into());
    colors.border = Some(palette.line.into());
    colors.input = Some(palette.line.into());
    colors.ring = Some(palette.focus.into());
    colors.link = Some(palette.focus.into());
    colors.link_hover = Some(palette.focus.into());
    colors.link_active = Some(palette.focus.into());
    colors.caret = Some(palette.ink.into());
    colors.sidebar = Some(palette.panel.into());
    colors.sidebar_foreground = Some(palette.ink.into());
    colors.sidebar_border = Some(palette.line.into());
    colors.list_hover = Some(palette.highlight.into());
    colors.list_active = Some(palette.highlight.into());
    colors.list_active_border = Some(palette.focus.into());
    colors.secondary = Some(palette.panel.into());
    colors.secondary_foreground = Some(palette.ink.into());
    colors.secondary_active = Some(palette.highlight.into());
    colors.secondary_hover = Some(palette.highlight.into());
    colors.primary = Some(palette.ink.into());
    colors.primary_foreground = Some(palette.paper.into());
    colors.primary_active = Some(palette.focus.into());
    colors.primary_hover = Some(palette.focus.into());
    config
}

#[cfg(test)]
mod tests {
    use super::{save_preferences, ClientOptions, Panel, ThemeChoice};
    use std::fs;

    #[test]
    fn theme_preference_can_be_replaced_and_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Postline").join("appearance");
        save_preferences(&path, ThemeChoice::Light, ClientOptions::default()).unwrap();
        let mut options = ClientOptions {
            enter_sends: false,
            chat_tabs: true,
            wallpaper_strength: 40,
            wallpaper_fit: true,
            animate_modals: false,
            ..Default::default()
        };
        options.transparency[super::wallpaper::Region::Members as usize] = 0;
        options.panels.set(Panel::Friends, 750.0);
        options.positions.navigation = super::themes::Side::Right;
        options.positions.members = super::themes::Side::Left;
        options.positions.friends = super::themes::Side::Right;
        options.positions.members_visible = Some(false);
        save_preferences(&path, ThemeChoice::Dark, options).unwrap();
        let saved = fs::read_to_string(path).unwrap();
        let mut lines = saved.lines();
        assert!(ThemeChoice::parse(lines.next().unwrap()) == ThemeChoice::Dark);
        assert!(ClientOptions::parse(lines) == options);
        assert!(ClientOptions::parse("light".lines().skip(1)) == ClientOptions::default());
        assert!(ThemeChoice::parse("unknown") == ThemeChoice::System);
    }
    #[test]
    fn locale_preferences_preserve_tags_and_recover_unknown_catalogs() {
        use crate::locale::Language;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("appearance");
        for language in Language::ALL {
            let options = ClientOptions {
                language: *language,
                ..Default::default()
            };
            save_preferences(&path, ThemeChoice::System, options).unwrap();
            let saved = fs::read_to_string(&path).unwrap();
            assert_eq!(
                ClientOptions::parse(saved.lines().skip(1)).language,
                *language
            );
        }
        assert_eq!(
            ClientOptions::parse(["language=ru"].into_iter()).language,
            Language::from_tag("ru").unwrap()
        );
        assert_eq!(
            ClientOptions::parse(["language=en"].into_iter()).language,
            Language::from_tag("en").unwrap()
        );
        assert_eq!(
            ClientOptions::parse(["language=missing"].into_iter()).language,
            Language::DEFAULT
        );
    }
}
