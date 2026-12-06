use super::*;

pub(super) const SURFACE_COLOR_START: usize = COLOR_KEYS.len() + 15;
pub(super) const COLOR_COUNT: usize = SURFACE_COLOR_START + 4;

// Keep presentation order independent of the on-disk color and metric IDs.
// A parameter belongs to one group and one section; reset/copy use the same
// mapping as rendering, so moving a parameter cannot leave it behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    BaseColors, InteractionColors, StatusColors,
    Effects, Canvas, Panel, Toolbar,
    GeneralShape, PanelShape, Avatars, Text, PanelWidths,
    ControlGeometry, ControlColors, MenuGeometry, MenuColors,
    PopoverGeometry, PopoverColors, MotionSpeed, MenuMotion, PopoverMotion,
}

impl Section {
    pub(super) fn groups(self) -> &'static [Group] {
        use Group::*;
        match self {
            Self::Identity => &[],
            Self::Palette => &[BaseColors, InteractionColors, StatusColors],
            Self::Surfaces => &[Effects, Canvas, Panel, Toolbar],
            Self::Geometry => &[GeneralShape, PanelShape, Avatars],
            Self::Typography => &[Text],
            Self::Layout => &[PanelWidths],
            Self::Controls => &[ControlGeometry, ControlColors],
            Self::Menus => &[MenuGeometry, MenuColors],
            Self::Popovers => &[PopoverGeometry, PopoverColors],
            Self::Motion => &[MotionSpeed, MenuMotion, PopoverMotion],
        }
    }

    pub(super) fn color_indices(self) -> impl Iterator<Item = usize> {
        self.groups().iter().copied().flat_map(Group::color_indices)
    }
}

impl Group {
    pub(super) fn label(self) -> &'static str {
        tr(match self {
            Self::BaseColors => "themes.studio.group.base_colors",
            Self::InteractionColors => "themes.studio.group.interactions",
            Self::StatusColors => "themes.studio.group.status_colors",
            Self::Effects => "themes.studio.group.effects",
            Self::Canvas => "themes.surface_canvas",
            Self::Panel => "themes.surface_panel",
            Self::Toolbar => "themes.surface_toolbar",
            Self::GeneralShape => "themes.studio.group.general_shape",
            Self::PanelShape => "themes.studio.group.panel_shape",
            Self::Avatars => "themes.studio.group.avatars",
            Self::Text => "themes.studio.typography",
            Self::PanelWidths => "themes.studio.group.panel_widths",
            Self::ControlGeometry | Self::MenuGeometry | Self::PopoverGeometry => "themes.studio.group.dimensions",
            Self::ControlColors | Self::MenuColors | Self::PopoverColors => "themes.colors",
            Self::MotionSpeed => "themes.motion.tempo",
            Self::MenuMotion => "themes.menus",
            Self::PopoverMotion => "themes.popovers",
        })
    }

    pub(super) fn color_indices(self) -> Vec<usize> {
        let base = COLOR_KEYS.len();
        match self {
            Self::BaseColors => (0..5).collect(),
            Self::InteractionColors => (5..10).collect(),
            Self::StatusColors => vec![10, 11, 12, 13, 15],
            Self::Canvas => vec![14],
            Self::Panel => (SURFACE_COLOR_START..SURFACE_COLOR_START + 2).collect(),
            Self::Toolbar => (SURFACE_COLOR_START + 2..COLOR_COUNT).collect(),
            Self::MenuColors => (base..base + 4).collect(),
            Self::PopoverColors => (base + 4..base + 8).collect(),
            Self::ControlColors => (base + 8..SURFACE_COLOR_START).collect(),
            _ => Vec::new(),
        }
    }

    pub(super) fn includes(self, metric: Metric) -> bool {
        match metric {
            Metric::Radius | Metric::LargeRadius | Metric::MediaRadius => self == Self::GeneralShape,
            Metric::FrameRadius | Metric::Frame(_) => self == Self::PanelShape,
            Metric::Presence => self == Self::Avatars,
            Metric::Font => self == Self::Text,
            Metric::Width(_) => self == Self::PanelWidths,
            Metric::Motion(_) => self == Self::MotionSpeed,
            Metric::Control(_) => self == Self::ControlGeometry,
            Metric::Surface(SurfaceMetric::CanvasAngle) => self == Self::Canvas,
            Metric::Surface(SurfaceMetric::PanelAngle | SurfaceMetric::PanelLift) => self == Self::Panel,
            Metric::Surface(SurfaceMetric::ToolbarAngle | SurfaceMetric::ToolbarLift) => self == Self::Toolbar,
            Metric::Popup(true, PopupMetric::Enter | PopupMetric::Exit | PopupMetric::Offset) => self == Self::MenuMotion,
            Metric::Popup(false, PopupMetric::Enter | PopupMetric::Exit | PopupMetric::Offset) => self == Self::PopoverMotion,
            Metric::Popup(true, _) => self == Self::MenuGeometry,
            Metric::Popup(false, _) => self == Self::PopoverGeometry,
        }
    }
}

/// All slider IDs are independent of their presentation groups.
pub(super) fn editor_metrics() -> Vec<Metric> {
    let mut metrics = vec![
        Metric::Radius,
        Metric::LargeRadius,
        Metric::MediaRadius,
        Metric::FrameRadius,
        Metric::Presence,
        Metric::Font,
        Metric::Width(Panel::Channels),
        Metric::Width(Panel::Conversations),
        Metric::Width(Panel::Members),
    ];
    for menu in [true, false] {
        for metric in [
            PopupMetric::Radius,
            PopupMetric::Row,
            PopupMetric::Padding,
            PopupMetric::Enter,
            PopupMetric::Exit,
            PopupMetric::Offset,
        ] {
            if menu || !matches!(metric, PopupMetric::Row) {
                metrics.push(Metric::Popup(menu, metric));
            }
        }
    }
    for metric in [
        ControlMetric::Radius,
        ControlMetric::Height,
        ControlMetric::Row,
        ControlMetric::Padding,
    ] {
        metrics.push(Metric::Control(metric));
    }
    for metric in [SurfaceMetric::CanvasAngle, SurfaceMetric::PanelAngle, SurfaceMetric::ToolbarAngle, SurfaceMetric::PanelLift, SurfaceMetric::ToolbarLift] {
        metrics.push(Metric::Surface(metric));
    }
    metrics.extend(themes::FrameTarget::ALL.map(Metric::Frame));
    metrics.extend(themes::MotionKind::ALL.map(Metric::Motion));
    metrics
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

pub(super) fn inherited_color(document: &Document, dark: bool, index: usize) -> gpui::Hsla {
    if index >= SURFACE_COLOR_START {
        let offset = index - SURFACE_COLOR_START;
        let kind = if offset < 2 { themes::Surface::Panel } else { themes::Surface::Toolbar };
        let (start, end, _) = themes::surface_colors(kind, document, dark);
        if offset % 2 == 0 { start } else { end }
    } else {
        let key = if let Some((key, _)) = COLOR_KEYS.get(index) {
            *key
        } else {
            ["panel", "text", "highlight", "border", "panel", "text", "highlight", "border",
             "panel", "text", "highlight", "border", "highlight", "panel", "muted"][index - COLOR_KEYS.len()]
        };
        document.palette(dark).color(key)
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
    if draft.author.chars().count() > 64 || draft.author.chars().any(char::is_control) {
        draft.author.clone_from(&fallback.author);
    }
    if draft.description.chars().count() > 240 || draft.description.chars().any(char::is_control) {
        draft.description.clone_from(&fallback.description);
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
        assert!(Section::Motion.color_indices().next().is_none());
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
    fn invalid_color_retains_the_last_valid_preview_and_inheritance_is_local() {
        let mut valid = themes::aero();
        valid.dark.set("panel", "#123456".into());
        let mut draft = valid.clone();
        draft.dark.set("panel", "#12".into());
        draft.geometry.radius = 19;
        let preview = preview_document(draft, &valid);
        assert_eq!(preview.dark.get("panel"), "#123456");
        assert_eq!(preview.geometry.radius, 19);
        for index in [COLOR_KEYS.len(), COLOR_KEYS.len()+4, COLOR_KEYS.len()+8] {
            assert_eq!(inherited_color(&preview, true, index), themes::parse_hex("#123456").unwrap());
        }
        assert_eq!(inherited_color(&preview, false, COLOR_KEYS.len()), valid.light.color("panel"));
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
