use super::*;

pub(super) const SURFACE_COLOR_START: usize = COLOR_KEYS.len() + 15;
pub(super) const COLOR_COUNT: usize = SURFACE_COLOR_START + 4;

impl Section {
    pub(super) fn color_range(self) -> std::ops::Range<usize> {
        let base = COLOR_KEYS.len();
        match self {
            Self::Palette => 0..base,
            Self::Menus => base..base + 4,
            Self::Popovers => base + 4..base + 8,
            Self::Controls => base + 8..SURFACE_COLOR_START,
            Self::Surfaces => SURFACE_COLOR_START..COLOR_COUNT,
            Self::Layout | Self::Geometry | Self::Frames | Self::Motion => 0..0,
        }
    }
}

impl Metric {
    pub(super) fn range(self) -> (f32, f32) {
        match self {
            Self::Radius | Self::Control(ControlMetric::Radius) => (0., 24.),
            Self::LargeRadius | Self::MediaRadius | Self::FrameRadius | Self::Presence | Self::Frame(_) | Self::Popup(_, PopupMetric::Radius) => (0., 32.),
            Self::Font => (12., 22.),
            Self::Width(panel) => (panel.min_width(), panel.max_width()),
            Self::Popup(_, PopupMetric::Row) => (24., 48.),
            Self::Popup(_, PopupMetric::Padding | PopupMetric::Offset) => (0., 16.),
            Self::Popup(_, PopupMetric::Enter | PopupMetric::Exit) => (0., 300.),
            Self::Control(ControlMetric::Height) => (28., 44.),
            Self::Control(ControlMetric::Row) => (32., 52.),
            Self::Control(ControlMetric::Padding) => (0., 20.),
            Self::Surface(SurfaceMetric::PanelLift | SurfaceMetric::ToolbarLift) => (0., 100.),
            Self::Surface(_) => (0., 360.),
            Self::Motion(_) => (50., 200.),
        }
    }

    pub(super) fn raw(self, document: &Document) -> Option<f32> {
        Some(match self {
            Self::Radius => document.geometry.radius.into(),
            Self::LargeRadius => document.geometry.large_radius.into(),
            Self::MediaRadius => return document.geometry.media_radius.map(f32::from),
            Self::FrameRadius => return document.geometry.frame_radius.map(f32::from),
            Self::Presence => document.geometry.presence_radius.into(),
            Self::Font => document.geometry.font_size.into(),
            Self::Width(panel) => document.layout.widths.get(panel),
            Self::Frame(target) => return document.components.frames.get(target).map(f32::from),
            Self::Motion(kind) => document.components.motion.percent(kind).into(),
            Self::Surface(metric) => {
                let style = &document.components.surfaces;
                match metric {
                    SurfaceMetric::CanvasAngle => style.canvas_angle.into(),
                    SurfaceMetric::PanelAngle => style.panel_angle.into(),
                    SurfaceMetric::ToolbarAngle => style.toolbar_angle.into(),
                    SurfaceMetric::PanelLift => return style.panel_lift.map(f32::from),
                    SurfaceMetric::ToolbarLift => return style.toolbar_lift.map(f32::from),
                }
            }
            Self::Popup(menu, metric) => {
                let style = if menu { &document.components.menu } else { &document.components.popover };
                match metric {
                    PopupMetric::Radius => return style.radius.map(f32::from),
                    PopupMetric::Row => style.row_height.into(),
                    PopupMetric::Padding => style.padding.into(),
                    PopupMetric::Enter => style.enter_ms.into(),
                    PopupMetric::Exit => style.exit_ms.into(),
                    PopupMetric::Offset => style.offset.into(),
                }
            }
            Self::Control(metric) => {
                let style = &document.components.controls;
                match metric {
                    ControlMetric::Radius => return style.radius.map(f32::from),
                    ControlMetric::Height => style.height.into(),
                    ControlMetric::Row => style.row_height.into(),
                    ControlMetric::Padding => style.padding.into(),
                }
            }
        })
    }

    pub(super) fn value(self, document: &Document) -> f32 {
        self.raw(document).unwrap_or_else(|| {
            if let Self::Frame(target) = self {
                target.radius(document).into()
            } else if let Self::Surface(metric) = self {
                document.components.surfaces.lift(metric == SurfaceMetric::ToolbarLift, document.geometry.gloss).into()
            } else if matches!(self, Self::FrameRadius) {
                document.geometry.large_radius.into()
            } else {
                document.geometry.radius.into()
            }
        })
    }

    pub(super) fn set(self, document: &mut Document, value: Option<f32>) {
        let number = value.unwrap_or_default();
        match self {
            Self::Radius => document.geometry.radius = number as u8,
            Self::LargeRadius => document.geometry.large_radius = number as u8,
            Self::MediaRadius => document.geometry.media_radius = value.map(|radius| radius as u8),
            Self::FrameRadius => document.geometry.frame_radius = value.map(|radius| radius as u8),
            Self::Presence => document.geometry.presence_radius = number as u8,
            Self::Font => document.geometry.font_size = number as u8,
            Self::Width(panel) => document.layout.widths.set(panel, number),
            Self::Frame(target) => document.components.frames.set(target, value.map(|v| v as u8)),
            Self::Motion(kind) => document.components.motion.set_percent(kind, value.unwrap_or(100.) as u16),
            Self::Surface(metric) => {
                let style = &mut document.components.surfaces;
                match metric {
                    SurfaceMetric::CanvasAngle => style.canvas_angle = number as u16,
                    SurfaceMetric::PanelAngle => style.panel_angle = number as u16,
                    SurfaceMetric::ToolbarAngle => style.toolbar_angle = number as u16,
                    SurfaceMetric::PanelLift => style.panel_lift = value.map(|v| v as u8),
                    SurfaceMetric::ToolbarLift => style.toolbar_lift = value.map(|v| v as u8),
                }
            }
            Self::Popup(menu, metric) => {
                let style = if menu { &mut document.components.menu } else { &mut document.components.popover };
                match metric {
                    PopupMetric::Radius => style.radius = value.map(|radius| radius as u8),
                    PopupMetric::Row => style.row_height = number as u8,
                    PopupMetric::Padding => style.padding = number as u8,
                    PopupMetric::Enter => style.enter_ms = number as u16,
                    PopupMetric::Exit => style.exit_ms = number as u16,
                    PopupMetric::Offset => style.offset = number as u8,
                }
            }
            Self::Control(metric) => {
                let style = &mut document.components.controls;
                match metric {
                    ControlMetric::Radius => style.radius = value.map(|radius| radius as u8),
                    ControlMetric::Height => style.height = number as u8,
                    ControlMetric::Row => style.row_height = number as u8,
                    ControlMetric::Padding => style.padding = number as u8,
                }
            }
        }
    }

    pub(super) fn label(self) -> &'static str {
        tr(match self {
            Self::Radius => "themes.corner_radius",
            Self::LargeRadius => "themes.large_corner_radius",
            Self::MediaRadius => "themes.media_corner_radius",
            Self::FrameRadius => "themes.frame_corner_radius",
            Self::Presence => "themes.status_indicator_radius",
            Self::Font => "themes.font_size",
            Self::Width(panel) => return panel_label(panel),
            Self::Frame(target) => return target.label(),
            Self::Motion(kind) => match kind {
                themes::MotionKind::Global => "themes.motion.tempo",
                themes::MotionKind::Controls => "themes.motion.controls",
                themes::MotionKind::Switches => "themes.motion.switches",
                themes::MotionKind::Popups => "themes.motion.popups",
                themes::MotionKind::Modals => "themes.motion.modals",
                themes::MotionKind::Panels => "themes.motion.panels",
                themes::MotionKind::Media => "themes.motion.media",
                themes::MotionKind::Tabs => "themes.motion.tabs",
            },
            Self::Surface(metric) => match metric {
                SurfaceMetric::CanvasAngle => "themes.canvas_gradient_angle",
                SurfaceMetric::PanelAngle => "themes.panel_gradient_angle",
                SurfaceMetric::ToolbarAngle => "themes.toolbar_gradient_angle",
                SurfaceMetric::PanelLift => "themes.panel_gloss_strength",
                SurfaceMetric::ToolbarLift => "themes.toolbar_gloss_strength",
            },
            Self::Popup(_, metric) => match metric {
                PopupMetric::Radius => "themes.radius",
                PopupMetric::Row => "themes.row_height_2",
                PopupMetric::Padding => "themes.padding",
                PopupMetric::Enter => "themes.enter_ms",
                PopupMetric::Exit => "themes.exit_ms",
                PopupMetric::Offset => "themes.animation_offset",
            },
            Self::Control(metric) => match metric {
                ControlMetric::Radius => "themes.radius",
                ControlMetric::Height => "themes.button_and_field_height",
                ControlMetric::Row => "themes.row_height",
                ControlMetric::Padding => "themes.button_padding",
            },
        })
    }
}

pub(super) fn field_label(index: usize) -> String {
    if index >= SURFACE_COLOR_START {
        tr(["themes.panel_gradient_start", "themes.panel_gradient_end", "themes.toolbar_gradient_start", "themes.toolbar_gradient_end"][index - SURFACE_COLOR_START]).to_owned()
    } else {
        COLOR_KEYS.get(index).map_or_else(|| component_color_label(index - COLOR_KEYS.len()), |(_, key)| tr(key).to_owned())
    }
}

pub(super) fn inherited_color(document: &Document, dark: bool, index: usize, cx: &gpui::App) -> gpui::Hsla {
    if index >= SURFACE_COLOR_START {
        let offset = index - SURFACE_COLOR_START;
        let kind = if offset < 2 { themes::Surface::Panel } else { themes::Surface::Toolbar };
        let (start, end, _) = themes::surface_colors(kind, document, dark);
        if offset % 2 == 0 { start } else { end }
    } else {
        COLOR_KEYS.get(index).map_or(Theme::global(cx).colors.popover, |(key, _)| document.palette(dark).color(key))
    }
}

pub(super) fn color_value(document: &Document, dark: bool, index: usize) -> &str {
    if let Some((key, _)) = COLOR_KEYS.get(index) {
        return document.palette(dark).get(key);
    }
    if index >= SURFACE_COLOR_START {
        let style = &document.components.surfaces;
        let palette = if dark { &style.dark } else { &style.light };
        return palette.values()[index - SURFACE_COLOR_START].as_deref().unwrap_or_default();
    }
    let component = index - COLOR_KEYS.len();
    if component < 8 {
        let style = if component < 4 { &document.components.menu } else { &document.components.popover };
        let palette = if dark { &style.dark } else { &style.light };
        palette.values()[component % 4].as_deref().unwrap_or_default()
    } else {
        let style = &document.components.controls;
        let palette = if dark { &style.dark } else { &style.light };
        palette.values()[component - 8].as_deref().unwrap_or_default()
    }
}

pub(super) fn set_color(document: &mut Document, dark: bool, index: usize, value: String) {
    if let Some((key, _)) = COLOR_KEYS.get(index) {
        document.palette_mut(dark).set(key, value);
        return;
    }
    let value = (!value.is_empty()).then_some(value);
    if index >= SURFACE_COLOR_START {
        let style = &mut document.components.surfaces;
        let palette = if dark { &mut style.dark } else { &mut style.light };
        palette.set(index - SURFACE_COLOR_START, value);
        return;
    }
    let component = index - COLOR_KEYS.len();
    if component < 8 {
        let style = if component < 4 { &mut document.components.menu } else { &mut document.components.popover };
        let palette = if dark { &mut style.dark } else { &mut style.light };
        palette.set(component % 4, value);
    } else {
        let style = &mut document.components.controls;
        let palette = if dark { &mut style.dark } else { &mut style.light };
        palette.set(component - 8, value);
    }
}

pub(super) fn valid_color(value: &str, index: usize) -> bool {
    (index >= COLOR_KEYS.len() && value.is_empty()) || themes::parse_hex(value).is_some()
}

pub(super) fn preview_document(mut draft: Document, fallback: &Document) -> Document {
    if draft.name.is_empty() || draft.name.chars().count() > 64 || draft.name.chars().any(char::is_control) {
        draft.name.clone_from(&fallback.name);
    }
    for dark in [false, true] {
        for index in 0..COLOR_COUNT {
            if !valid_color(color_value(&draft, dark, index), index) {
                set_color(&mut draft, dark, index, color_value(fallback, dark, index).to_owned());
            }
        }
    }
    draft
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_metrics_have_percent_units_and_no_palette_values() {
        let mut document = themes::paper();
        let global = Metric::Motion(themes::MotionKind::Global);
        let media = Metric::Motion(themes::MotionKind::Media);
        assert_eq!(global.range(), (50., 200.));
        assert!(Section::Motion.color_range().is_empty());
        assert!(Section::Motion.includes(global));
        assert!(!Section::Geometry.includes(media));
        global.set(&mut document, Some(75.));
        media.set(&mut document, Some(150.));
        assert_eq!(global.value(&document), 75.);
        assert_eq!(media.value(&document), 150.);
        assert_eq!(document.components.motion.duration(themes::MotionKind::Media, 200), 225);
        assert!(document.components.motion.has_group_adjustments());
        media.set(&mut document, None);
        assert!(!document.components.motion.has_group_adjustments());
    }

    #[test]
    fn surface_metrics_and_optional_palette_preserve_inheritance() {
        let mut document = themes::aero();
        let lift = Metric::Surface(SurfaceMetric::PanelLift);
        assert_eq!(lift.raw(&document), None);
        assert_eq!(lift.value(&document), 7.);
        lift.set(&mut document, Some(0.));
        assert_eq!(lift.value(&document), 0.);
        lift.set(&mut document, None);
        assert_eq!(lift.value(&document), 7.);
        set_color(&mut document, true, SURFACE_COLOR_START, "#123456".into());
        assert_eq!(color_value(&document, true, SURFACE_COLOR_START), "#123456");
        assert_eq!(color_value(&document, false, SURFACE_COLOR_START), "");
        set_color(&mut document, true, SURFACE_COLOR_START, String::new());
        assert_eq!(color_value(&document, true, SURFACE_COLOR_START), "");
    }
    #[test]
    fn incomplete_colors_do_not_block_other_preview_changes() {
        let original = themes::paper();
        let mut draft = original.clone();
        draft.palette_mut(false).set("background", "#12".into());
        draft.palette_mut(false).set("text", "#334455".into());
        draft.geometry.radius = 9;
        let preview = preview_document(draft, &original);
        assert_eq!(preview.light.get("background"), original.light.get("background"));
        assert_eq!(preview.light.get("text"), "#334455");
        assert_eq!(preview.geometry.radius, 9);
        assert!(preview.validate().is_ok());
    }

    #[test]
    fn resetting_an_inherited_radius_preserves_inheritance() {
        let original = themes::paper();
        let mut draft = original.clone();
        let metric = Metric::Popup(true, PopupMetric::Radius);
        metric.set(&mut draft, Some(12.));
        metric.set(&mut draft, metric.raw(&original));
        draft.geometry.radius = 9;
        assert_eq!(metric.raw(&draft), None);
        assert_eq!(metric.value(&draft), 9.);
    }
}
