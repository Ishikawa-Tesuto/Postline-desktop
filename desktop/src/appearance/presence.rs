use gpui::{px, App, Global, Hsla, Pixels};
use gpui_component::Theme;
use serde::Deserialize;
use std::{collections::HashMap, fs, path::Path};

/// Postline-specific tokens, keyed by the active theme's exact name.
#[derive(Default, Deserialize)]
pub(crate) struct ThemeOverrides {
    #[serde(default)]
    themes: HashMap<String, ThemeTokens>,
}

impl Global for ThemeOverrides {}

#[derive(Default, Deserialize)]
struct ThemeTokens {
    #[serde(default)]
    presence: PresenceTokens,
}

#[derive(Default, Deserialize)]
struct PresenceTokens {
    radius: Option<f32>,
    online: Option<String>,
    idle: Option<String>,
    dnd: Option<String>,
    offline: Option<String>,
    border: Option<String>,
    offline_symbol: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct PresenceStyle {
    pub(crate) radius: Pixels,
    pub(crate) online: Hsla,
    pub(crate) idle: Hsla,
    pub(crate) dnd: Hsla,
    pub(crate) offline: Hsla,
    pub(crate) border: Hsla,
    pub(crate) offline_symbol: Hsla,
}

impl ThemeOverrides {
    pub(super) fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    fn resolve(&self, name: &str, size: Pixels, mut style: PresenceStyle) -> PresenceStyle {
        if let Some(tokens) = self.themes.get(name) {
            let tokens = &tokens.presence;
            if let Some(radius) = tokens.radius.filter(|value| value.is_finite()) {
                style.radius = px(radius);
            }
            for (target, value) in [
                (&mut style.online, &tokens.online),
                (&mut style.idle, &tokens.idle),
                (&mut style.dnd, &tokens.dnd),
                (&mut style.offline, &tokens.offline),
                (&mut style.border, &tokens.border),
                (&mut style.offline_symbol, &tokens.offline_symbol),
            ] {
                if let Some(color) = value.as_deref().and_then(parse_color) {
                    *target = color;
                }
            }
        }
        style.radius = style.radius.max(px(0.)).min(size / 2.);
        style
    }
}

impl PresenceStyle {
    pub(crate) fn for_preview(size: Pixels, preview: &super::themes::PreviewStyle) -> Self {
        Self {
            radius: px(f32::from(preview.document.geometry.presence_radius)).min(size / 2.),
            online: preview.color("online"), idle: preview.color("idle"),
            dnd: preview.color("dnd"), offline: preview.color("offline"),
            border: preview.color("background"), offline_symbol: preview.color("panel"),
        }
    }
}

pub(crate) fn presence_style(size: Pixels, cx: &App) -> PresenceStyle {
    let theme = Theme::global(cx);
    let base = PresenceStyle {
        radius: theme.radius,
        online: theme.colors.success,
        idle: gpui::rgb(0xf0b232).into(),
        dnd: gpui::rgb(0xed4245).into(),
        offline: theme.colors.muted_foreground,
        border: theme.colors.background,
        offline_symbol: theme.colors.sidebar,
    };
    let mut style=cx.global::<ThemeOverrides>().resolve(theme.theme_name().as_ref(),size,base);
    let document=cx.global::<super::themes::ThemeLibrary>().effective_ref();
    if !document.paper_style(){
        let p=document.palette(theme.mode.is_dark());
        style.radius=px(document.geometry.presence_radius as f32).min(size/2.);
        style.online=p.color("online");style.idle=p.color("idle");style.dnd=p.color("dnd");style.offline=p.color("offline");
        style.border=p.color("background");style.offline_symbol=p.color("panel");
    }
    style
}

fn parse_color(value: &str) -> Option<Hsla> {
    let hex = value.strip_prefix('#')?;
    if !hex.is_ascii() || !matches!(hex.len(), 6 | 8) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    Some(if hex.len() == 6 {
        gpui::rgb(value).into()
    } else {
        gpui::rgba(value).into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> PresenceStyle {
        PresenceStyle {
            radius: px(0.),
            online: gpui::rgb(0x008844).into(),
            idle: gpui::rgb(0xeebb33).into(),
            dnd: gpui::rgb(0xdd3333).into(),
            offline: gpui::rgb(0x888888).into(),
            border: gpui::rgb(0x111111).into(),
            offline_symbol: gpui::rgb(0x222222).into(),
        }
    }

    #[test]
    fn theme_tokens_are_scoped_and_status_colors_are_independent() {
        let config: ThemeOverrides = serde_json::from_str(
            r##"{"themes":{
            "Paper A3 Light":{"presence":{"online":"#b58de8","offline":"#7c677e"}},
            "Custom":{"presence":{"radius":10,"border":"#abcdef80"}}
        }}"##,
        )
        .unwrap();
        let paper = config.resolve("Paper A3 Light", px(20.), base());
        assert_eq!(paper.radius, px(0.));
        assert_eq!(paper.online, gpui::Hsla::from(gpui::rgb(0xb58de8)));
        assert_eq!(paper.offline, gpui::Hsla::from(gpui::rgb(0x7c677e)));
        let other = config.resolve("Paper A3 Dark", px(20.), base());
        assert_eq!(other.online, base().online);
        let custom = config.resolve("Custom", px(20.), base());
        assert_eq!(custom.radius, px(10.));
        assert_eq!(custom.border, gpui::Hsla::from(gpui::rgba(0xabcdef80)));
        assert_eq!(config.resolve("Custom", px(9.), base()).radius, px(4.5));
    }

    #[test]
    fn invalid_colors_and_missing_files_keep_theme_defaults() {
        let config: ThemeOverrides = serde_json::from_str(
            r##"{"themes":{
            "Custom":{"presence":{"radius":-10,"online":"#zzzzzz","offline":"red"}}
        }}"##,
        )
        .unwrap();
        let style = config.resolve("Custom", px(20.), base());
        assert_eq!(style.radius, px(0.));
        assert_eq!(style.online, base().online);
        assert_eq!(style.offline, base().offline);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("theme-overrides.json");
        assert!(ThemeOverrides::load(&path).themes.is_empty());
        fs::write(&path, "bad json").unwrap();
        assert!(ThemeOverrides::load(&path).themes.is_empty());
        fs::write(&path, r#"{"themes":{"Custom":{"presence":{"radius":4}}}}"#).unwrap();
        assert_eq!(
            ThemeOverrides::load(&path)
                .resolve("Custom", px(20.), base())
                .radius,
            px(4.)
        );
    }
}
