//! Device-local placement and dimensions for floating workspace widgets.
//! These settings are deliberately independent of the selected color theme.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, io::Write, path::PathBuf};

pub(crate) mod floating;

pub(crate) const MARGIN: f32 = 12.0;
pub(crate) const ACCOUNT_WIDTH: f32 = 240.0;
pub(crate) const ACCOUNT_MIN_WIDTH: f32 = 200.0;
pub(crate) const ACCOUNT_MAX_WIDTH: f32 = 400.0;
pub(crate) const ACCOUNT_ROW_HEIGHT: f32 = 54.0;
pub(crate) const ACCOUNT_HEIGHT: f32 = ACCOUNT_ROW_HEIGHT + 2.0; // Outer border
pub(crate) const VOICE_DOCK_SECTION_HEIGHT: f32 = 94.0;
pub(crate) const VOICE_DOCK_DIVIDER_HEIGHT: f32 = 1.0;

pub(crate) fn account_dock_dimensions(
    voice_active: bool,
    viewport_width: f32,
    preferred_width: f32,
) -> (f32, f32) {
    // Keep the outer frame and the account row the same width with or without voice.
    let height = if voice_active {
        VOICE_DOCK_SECTION_HEIGHT + VOICE_DOCK_DIVIDER_HEIGHT + ACCOUNT_HEIGHT
    } else {
        ACCOUNT_HEIGHT
    };
    (preferred_width.min((viewport_width - MARGIN * 2.0).max(0.0)), height)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub(crate) enum WidgetId {
    #[serde(rename = "accountPanel")]
    AccountPanel,
}

impl WidgetId {
    pub(crate) const ALL: [Self; 1] = [Self::AccountPanel];

    pub(crate) fn dimensions(self) -> (f32, f32) {
        match self {
            Self::AccountPanel => (ACCOUNT_WIDTH, ACCOUNT_HEIGHT),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub(crate) enum Placement {
    Corner {
        anchor: Corner,
        #[serde(rename = "offsetX")]
        offset_x: f32,
        #[serde(rename = "offsetY")]
        offset_y: f32,
    },
    Free { x: f32, y: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Corner {
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
}

impl Default for Placement {
    fn default() -> Self {
        Self::Corner {
            anchor: Corner::BottomLeft,
            offset_x: MARGIN,
            offset_y: MARGIN,
        }
    }
}

impl Placement {
    pub(crate) fn resolve(self, viewport: (f32, f32), size: (f32, f32)) -> (f32, f32) {
        let (width, height) = viewport;
        let (widget_w, widget_h) = size;
        let max_x = (width - widget_w - MARGIN).max(0.0);
        let max_y = (height - widget_h - MARGIN).max(0.0);
        let min_x = MARGIN.min(max_x);
        let min_y = MARGIN.min(max_y);
        let clamp_x = |x: f32| if x.is_finite() { x.clamp(min_x, max_x) } else { min_x };
        let clamp_y = |y: f32| if y.is_finite() { y.clamp(min_y, max_y) } else { min_y };
        match self {
            Self::Corner { anchor, offset_x, offset_y } => {
                let offset_x = if offset_x.is_finite() { offset_x.max(0.0) } else { MARGIN };
                let offset_y = if offset_y.is_finite() { offset_y.max(0.0) } else { MARGIN };
                let x = match anchor {
                    Corner::BottomLeft | Corner::TopLeft => offset_x,
                    Corner::BottomRight | Corner::TopRight => width - widget_w - offset_x,
                };
                let y = match anchor {
                    Corner::TopLeft | Corner::TopRight => offset_y,
                    Corner::BottomLeft | Corner::BottomRight => height - widget_h - offset_y,
                };
                (clamp_x(x), clamp_y(y))
            }
            Self::Free { x, y } => {
                let available_x = (max_x - min_x).max(0.0);
                let available_y = (max_y - min_y).max(0.0);
                (clamp_x(min_x + x.clamp(0.0, 1.0) * available_x),
                 clamp_y(min_y + y.clamp(0.0, 1.0) * available_y))
            }
        }
    }

    /// Store positions relative to the usable viewport, not a specific monitor resolution.
    pub(crate) fn from_pixels(x: f32, y: f32, viewport: (f32, f32), size: (f32, f32)) -> Self {
        Self::Free {
            x: normalized_position(x, viewport.0, size.0),
            y: normalized_position(y, viewport.1, size.1),
        }
    }

    pub(crate) fn with_free_x(self, x: f32, viewport_width: f32, width: f32) -> Self {
        match self {
            Self::Free { y, .. } => Self::Free {
                x: normalized_position(x, viewport_width, width),
                y,
            },
            corner => corner,
        }
    }
}

fn normalized_position(origin: f32, viewport: f32, size: f32) -> f32 {
    let max = (viewport - size - MARGIN).max(0.0);
    let min = MARGIN.min(max);
    ((origin - min) / (max - min).max(1.0)).clamp(0.0, 1.0)
}

fn version() -> u32 { 1 }

fn default_account_width() -> f32 { ACCOUNT_WIDTH }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct WorkspaceLayout {
    #[serde(default = "version")]
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) widgets: BTreeMap<WidgetId, Placement>,
    #[serde(default = "default_account_width", rename = "accountPanelWidth")]
    account_width: f32,
    #[serde(default, rename = "voiceChat", skip_serializing_if = "Option::is_none")]
    pub(crate) voice_chat: Option<floating::FloatingBounds>,
}

impl Default for WorkspaceLayout {
    fn default() -> Self {
        let mut widgets = BTreeMap::new();
        for widget in WidgetId::ALL { widgets.insert(widget, Placement::default()); }
        Self { version: version(), widgets, account_width: ACCOUNT_WIDTH, voice_chat: None }
    }
}

impl WorkspaceLayout {
    pub(crate) fn position(&self, widget: WidgetId) -> Placement {
        self.widgets.get(&widget).copied().unwrap_or_default()
    }

    pub(crate) fn set(&mut self, widget: WidgetId, placement: Placement) {
        self.widgets.insert(widget, placement);
    }

    pub(crate) fn account_width(&self) -> f32 {
        self.account_width.clamp(ACCOUNT_MIN_WIDTH, ACCOUNT_MAX_WIDTH)
    }

    pub(crate) fn set_account_width(&mut self, width: f32) {
        self.account_width = width.clamp(ACCOUNT_MIN_WIDTH, ACCOUNT_MAX_WIDTH);
    }
}

pub(crate) struct LayoutStore {
    pub(crate) path: Option<PathBuf>,
}

impl LayoutStore {
    pub(crate) fn new() -> Self {
        Self { path: dirs::config_dir().map(|dir| dir.join("Postline").join("layout.json")) }
    }

    pub(crate) fn load(&self) -> WorkspaceLayout {
        self.path.as_ref().and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<WorkspaceLayout>(&bytes).ok())
            .filter(|layout| layout.version == version())
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, layout: &WorkspaceLayout) -> io::Result<()> {
        let path = self.path.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No configuration directory"))?;
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut file, layout).map_err(io::Error::other)?;
        file.write_all(b"\n")?;
        file.persist(path).map(|_| ()).map_err(|error| error.error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_position_stays_inside_window() {
        for viewport in [(1200., 700.), (320., 240.), (185., 60.)] {
            let (x, y) = Placement::default().resolve(viewport, WidgetId::AccountPanel.dimensions());
            assert!(x >= 0. && y >= 0.);
            assert!(x <= viewport.0.max(0.) && y <= viewport.1.max(0.));
        }
    }

    #[test]
    fn free_position_scales_with_window() {
        let size = WidgetId::AccountPanel.dimensions();
        let p = Placement::from_pixels(380., 400., (1000., 700.), size);
        let (x, y) = p.resolve((1600., 900.), size);
        assert!(x > 380. && y > 400.);
    }

    #[test]
    fn unified_dock_anchors_as_one_widget() {
        let viewport = (1200.0, 750.0);
        let connected = account_dock_dimensions(true, viewport.0, ACCOUNT_WIDTH);
        let normal = account_dock_dimensions(false, viewport.0, ACCOUNT_WIDTH);
        assert_eq!(normal, (240.0, 56.0));
        assert_eq!(connected.0, ACCOUNT_WIDTH);
        assert_eq!(normal.0, connected.0, "voice join must not resize the dock");
        assert_eq!(WidgetId::AccountPanel.dimensions().0, connected.0);
        assert_eq!(connected.1, ACCOUNT_HEIGHT + VOICE_DOCK_SECTION_HEIGHT + VOICE_DOCK_DIVIDER_HEIGHT);
        let (joined_x, joined_y) = Placement::default().resolve(viewport, connected);
        let (normal_x, normal_y) = Placement::default().resolve(viewport, normal);
        assert_eq!(joined_x, normal_x);
        assert_eq!(joined_y + connected.1, normal_y + normal.1);
        assert_eq!(joined_y, 750.0 - 12.0 - connected.1);
    }

    #[test]
    fn dock_width_stays_constant_when_voice_toggles_in_narrow_windows() {
        for width in [160.0_f32, 220.0, 260.0, 400.0, 1200.0] {
            for preferred in [ACCOUNT_MIN_WIDTH, ACCOUNT_WIDTH, ACCOUNT_MAX_WIDTH] {
                let connected = account_dock_dimensions(true, width, preferred);
                let disconnected = account_dock_dimensions(false, width, preferred);
                assert_eq!(connected.0, disconnected.0);
                assert_eq!(connected.0, preferred.min(width - 2.0 * MARGIN));
            }
        }
    }

    #[test]
    fn unified_dock_respects_right_edge_for_corner_placement() {
        let viewport = (900.0, 600.0);
        let dims = account_dock_dimensions(true, viewport.0, ACCOUNT_WIDTH);
        let position = Placement::Corner {
            anchor: Corner::BottomRight, offset_x: MARGIN, offset_y: MARGIN,
        }.resolve(viewport, dims);
        assert_eq!(position.0 + dims.0, viewport.0 - MARGIN);
        assert_eq!(position.1 + dims.1, viewport.1 - MARGIN);
    }

    #[test]
    fn layout_round_trip() {
        let mut layout = WorkspaceLayout::default();
        layout.set_account_width(312.);
        layout.voice_chat = Some(floating::FloatingBounds {
            x: 300.0, y: 180.0, width: 550.0, height: 480.0,
        });
        let json = serde_json::to_string(&layout).unwrap();
        let loaded: WorkspaceLayout = serde_json::from_str(&json).unwrap();
        assert_eq!(layout, loaded);
    }

    #[test]
    fn saved_placement_without_a_width_keeps_the_default_size() {
        let layout: WorkspaceLayout = serde_json::from_str(
            r#"{"version":1,"widgets":{"accountPanel":{"mode":"free","x":0.7,"y":0.4}}}"#,
        )
        .unwrap();
        assert_eq!(
            layout.position(WidgetId::AccountPanel),
            Placement::Free { x: 0.7, y: 0.4 }
        );
        assert_eq!(layout.account_width(), ACCOUNT_WIDTH);
        assert_eq!(layout.voice_chat, None);
    }
}
