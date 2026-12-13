//! Data-only miniatures of the actual workspace structure. Never mount a live
//! server/chat or change the global theme to draw a gallery card.
use super::{themes, tr, Document};
use crate::server_icons::{HEADPHONES, MIC, SETTINGS};
use crate::ui::corner_inset;
use gpui::{div, prelude::*, px, Div, FontWeight, Pixels};
use themes::{FrameTarget, Side, Surface};

// GPUI's child overflow mask is rectangular. Scale the geometry along with the
// contents, and keep opaque descendants inside the parent's curved corners.
fn fitted_radius(radius: f32, scale: f32, shortest_side: f32) -> f32 {
    (radius * scale).max(0.).min(shortest_side.max(0.) / 2.)
}

struct Scene<'a> {
    doc: &'a Document,
    dark: bool,
    scale: f32,
}

impl Scene<'_> {
    fn bash(&self) -> bool { self.doc.geometry.design == themes::ConversationDesign::Bash }
    fn u(&self, n: f32) -> Pixels { px(n * self.scale) }
    fn color(&self, key: &str) -> gpui::Hsla { self.doc.palette(self.dark).color(key) }
    fn radius(&self, value: u8, shortest: f32) -> Pixels {
        px(fitted_radius(f32::from(value), self.scale, shortest * self.scale))
    }
    fn shape(&self, shortest: f32) -> Pixels { self.radius(self.doc.geometry.radius, shortest) }
    fn frame(&self, target: FrameTarget, shortest: f32) -> Div {
        let radius = self.radius(target.radius(self.doc), shortest);
        div().min_w(px(0.)).rounded(radius).overflow_hidden()
            .p(px(corner_inset(f32::from(radius))).max(self.u(6.)))
            .bg(themes::surface_for(Surface::Panel, self.doc, self.dark))
            .border_1().border_color(self.color("border"))
    }
    fn label(&self, label: impl Into<gpui::SharedString>, size: f32) -> Div {
        let label: gpui::SharedString = label.into();
        div().min_w(px(0.)).truncate().whitespace_nowrap().text_size(self.u(size))
            .line_height(self.u(size + 4.)).child(label)
    }
    fn avatar(&self, name: &str, size: f32, online: bool) -> Div {
        if self.bash() {
            let code = if online { "[+]".to_owned() } else { format!("[{}]", crate::server_icons::initial(name)) };
            return self.label(code, 11.).text_color(self.color("primary")).flex_shrink_0();
        }
        let radius = if self.doc.geometry.round_avatars { self.u(size / 2.) } else { px(0.) };
        let indicator = self.radius(self.doc.geometry.presence_radius, size * 0.28);
        div().relative().size(self.u(size)).flex_shrink_0().rounded(radius)
            .bg(self.color("highlight")).text_color(self.color("text"))
            .flex().items_center().justify_center().text_size(self.u(size * 0.48))
            .line_height(self.u(size)).child(crate::server_icons::initial(name))
            .when(online, |avatar| avatar.child(div().absolute()
                // The indicator sits inside the portrait, including circular ones.
                .left(self.u(size * 0.16)).bottom(self.u(size * 0.16))
                .size(self.u(size * 0.28)).rounded(indicator)
                .border_1().border_color(self.color("background")).bg(self.color("online"))))
    }
    fn icon(&self, icon: &'static str) -> Div {
        if self.bash() {
            if let Some(text) = themes::bash::glyph(icon) { return self.label(text, 11.); }
        }
        div().flex_shrink_0().size(self.u(20.)).flex().items_center().justify_center()
            .child(themes::aero::icon(self.doc.geometry.design == themes::ConversationDesign::Glass, icon, self.u(15.)))
    }
    fn account(&self, voice: bool) -> Div {
        self.frame(FrameTarget::Dock, 36.).flex().flex_col().gap(self.u(4.))
            .when(voice, |dock| dock.child(div().flex().flex_col().gap(self.u(2.))
                .child(self.label(tr("voice.connected"), 11.).text_color(self.color("online")))
                .child(self.label(tr("themes.ux.channel_voice"), 11.))
                .child(div().h(px(1.)).bg(self.color("border")))))
            .child(div().flex().items_center().gap(self.u(4.)).min_w(px(0.))
                .child(self.avatar("Alex", 24., true))
                .child(div().flex_1().min_w(px(0.)).flex().flex_col()
                    .child(self.label("Alex", 12.).font_weight(FontWeight::SEMIBOLD))
                    .child(self.label(tr("common.online"), 9.).w_full().text_color(self.color("muted"))))
                .child(self.icon(SETTINGS)))
    }
    fn channel_row(&self, label: &'static str, active: bool) -> Div {
        div().min_w(px(0.)).h(self.u(28.)).flex().items_center().px(self.u(8.))
            .rounded(self.shape(28.))
            .when(active, |row| self.doc.geometry.design.selection(row.relative(), self.color("selection"), self.color("accent"), self.scale))
            .when(self.bash(), |row| row.child(self.label(if active { "-> " } else { "|- " }, 11.).text_color(self.color("primary"))))
            .child(self.label(label, 12.).flex_1().text_color(self.color(if active { "text" } else { "muted" })))
    }
    fn navigation(&self, direct: bool) -> Div {
        self.frame(FrameTarget::Navigation, 130.).flex().flex_col().gap(self.u(5.))
            .child(div().flex().flex_1().min_h(px(0.)).min_w(px(0.)).gap(self.u(5.))
                .when(self.doc.layout.positions.navigation == Side::Right, |row| row.flex_row_reverse())
                .child(div().w(self.u(30.)).flex_shrink_0().flex().flex_col().items_center().gap(self.u(6.))
                    .children(["Postline", "Community", "Studio"].map(|name| self.avatar(name, 26., false))))
                .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap(self.u(3.))
                    .when(!direct, |column| column
                        .child(self.label("Community", 13.).w_full().font_weight(FontWeight::SEMIBOLD))
                        .when(self.bash(), |column| column.child(themes::bash::banner(self.color("primary"), self.scale * 0.6)))
                        .child(self.label(if self.bash() { "$ tree" } else { tr("themes.channels") }, 10.).w_full().text_color(self.color("muted")))
                        .child(self.channel_row(tr("themes.ux.channel_general"), true))
                        .child(self.channel_row(tr("themes.studio.sample_media_channel"), false))
                        .child(self.channel_row(if self.bash() { "[v] voice" } else { tr("themes.ux.channel_voice") }, false)))
                    .when(direct, |column| column
                        .child(self.label(tr("common.direct_messages"), 13.).font_weight(FontWeight::SEMIBOLD))
                        .child(self.channel_row(tr("home.friends"), true))
                        .children(["Mika", "Postline"].map(|name| div().flex().min_w(px(0.)).items_center().gap(self.u(4.))
                            .child(self.avatar(name, 22., true)).child(self.label(name, 11.)))))))
            .child(self.account(false))
    }
    fn message(&self, name: &'static str, key: &'static str, outgoing: bool) -> Div {
        let design = self.doc.geometry.design;
        let accent = self.color("primary");
        if self.bash() && self.doc.geometry.message_style.is_inline() {
            return div().flex().items_start().min_w(px(0.)).gap(self.u(4.))
                .child(self.label("[12:04]", 10.).flex_shrink_0().text_color(self.color("muted")))
                .child(self.label(format!("{name}$"), 11.).flex_shrink_0().text_color(accent))
                .child(div().min_w(px(0.)).flex_1().max_h(self.u(45.)).overflow_hidden().text_size(self.u(12.)).line_height(self.u(15.)).child(tr(key)));
        }
        if self.doc.geometry.message_style.is_inline() {
            return div().flex().items_start().min_w(px(0.)).gap(self.u(6.))
                .when(outgoing && design == themes::ConversationDesign::Ledger, |row| row.bg(self.color("panel")))
                .child(if design.time_column() {
                    self.label(if design == themes::ConversationDesign::Console { "12:04:03" } else { "12:04" }, 11.)
                        .w(self.u(design.clock_width())).flex_shrink_0().text_color(self.color("muted"))
                } else { self.avatar(name, 26., false) })
                .child(div().flex_1().min_w(px(0.)).flex().flex_col().items_start().gap(self.u(1.))
                    .map(|body| design.decorate_body(body, self.scale, self.color("border"), accent, true, true))
                    .child(self.label(if design == themes::ConversationDesign::Console { format!("> {name}") } else { name.to_owned() }, 12.).w_full().font_weight(FontWeight::SEMIBOLD))
                    .child(self.label(tr(key), f32::from(self.doc.geometry.font_size))));
        }

        div().flex().items_end().min_w(px(0.)).gap(self.u(6.))
            .when(design == themes::ConversationDesign::Prism, |row| row.items_start())
            .when(outgoing, |row| row.justify_end())
            .when(!outgoing, |row| row.child(self.avatar(name, 26., false)))
            .child(div().min_w(px(0.)).max_w_full().flex().flex_col()
                .map(|card| design.bubble_card(card, self.color(if outgoing { "highlight" } else { "panel" }), accent, outgoing))
                .rounded(self.shape(24.)).px(self.u(7.)).py(self.u(4.))
                .when(!outgoing, |bubble| bubble.child(
                    self.label(name, 11.).font_weight(FontWeight::SEMIBOLD)))
                .child(div().text_size(self.u(f32::from(self.doc.geometry.font_size)))
                    .child(gpui::StyledText::new(tr(key)).with_trailing_label(
                        "12:04", self.color("muted"),
                    ))))
    }
    fn tabs(&self) -> Div {
        use crate::server_icons::{CHAT, CLOSE, MAIL};
        let style = crate::ui::navigation::TabStyle::new(self.doc, self.dark, self.scale);
        let item = || div().flex().items_center().min_w(px(0.)).px(self.u(9.)).gap(self.u(6.));
        div().flex().items_center().flex_shrink_0().gap(self.u(4.)).px(self.u(6.))
            .bg(themes::surface_for(Surface::Toolbar, self.doc, self.dark))
            .child(style.frame(item(), false).child(self.icon(MAIL))
                .child(self.label(tr("chat_tools.primary_tab"), 13.)))
            .child(style.frame(item(), true).child(self.icon(CHAT))
                .child(self.label("general", 13.)).child(self.icon(CLOSE)))
    }

    fn composer(&self) -> Div {
        let controls = &self.doc.components.controls;
        let radius = self.radius(controls.radius.unwrap_or(self.doc.geometry.radius), f32::from(controls.height));
        let color = if self.dark { &controls.dark } else { &controls.light };
        let background = color.background.as_deref().and_then(themes::parse_hex).unwrap_or(self.color("panel"));
        let border = color.border.as_deref().and_then(themes::parse_hex).unwrap_or(self.color("border"));
        div().w_full().min_w(px(0.)).h(self.u(f32::from(controls.height))).flex_shrink_0()
            .rounded(radius).bg(self.doc.geometry.design.glossy_fill(background, 0.16))
            .child(self.label("+", 16.))
            .map(|bar| self.doc.geometry.design.composer(bar, if self.bash() { themes::bash::prompt_color(self.dark) } else { self.color("primary") }, border, self.scale))
            .flex().items_center().gap(self.u(6.)).px(self.u(6.).max(px(corner_inset(f32::from(radius)))))
            .child(self.label(tr("themes.ux.message_placeholder"), 12.).text_color(self.color("muted")))
    }
    fn conversation(&self, voice: bool) -> Div {
        div().flex().flex_col().flex_1().min_w(px(0.)).min_h(px(0.)).gap(self.u(7.))
            .child(div().flex().items_center().h(self.u(27.)).flex_shrink_0()
                .border_b_1().border_color(self.color("border"))
                .child(self.label(tr(if voice { "themes.ux.channel_voice" } else { "themes.ux.channel_general" }), 14.).font_weight(FontWeight::SEMIBOLD)))
            .child(self.message("Alex", "themes.ux.sample_message_one", false))
            .child(self.message("Postline", "themes.ux.sample_message_two", true))
            .when(self.scale >= 0.7 && !voice && !self.bash(), |chat| chat.child(
                div().flex().items_center().gap(self.u(5.)).min_w(px(0.))
                    .rounded(self.radius(self.doc.geometry.effective_media_radius(), 44.))
                    .bg(self.color("panel")).border_1().border_color(self.color("border"))
                    .p(self.u(8.)).child(self.icon(crate::server_icons::IMAGE))
                    .child(self.label(tr("themes.media_corner_radius"), 11.))))
            .child(div().flex_1())
            .when(self.bash(), |chat| chat.child(themes::bash::prompt("alex", "general", self.color("text"), self.color("accent"), self.scale)))
            .child(self.composer())
    }
    fn members(&self) -> Div {
        self.frame(FrameTarget::Members, 90.).flex().flex_col().gap(self.u(6.))
            .child(self.label(tr("common.members"), 12.).font_weight(FontWeight::SEMIBOLD))
            .children(["Alex", "Postline", "Mika"].map(|name| div().flex().items_center().gap(self.u(6.)).min_w(px(0.))
                .child(self.avatar(name, 24., true)).child(self.label(name, 12.))))
    }
    fn friends(&self) -> Div {
        div().flex().flex_col().flex_1().min_w(px(0.)).gap(self.u(7.))
            .child(self.label(tr("home.friends"), 14.).font_weight(FontWeight::SEMIBOLD))
            .child(self.label(tr("common.online"), 11.).text_color(self.color("muted")))
            .children(["Mika", "Postline", "Alex"].map(|name| div().flex().min_w(px(0.)).items_center().gap(self.u(6.))
                .border_b_1().border_color(self.color("border")).py(self.u(5.))
                .child(self.avatar(name, 28., true))
                .child(div().flex_1().min_w(px(0.)).child(self.label(name, 12.)))
                .child(self.icon(crate::server_icons::CHAT))))
    }
    fn voice_tile(&self) -> Div {
        self.frame(FrameTarget::VoiceTile, 88.).flex().flex_col().items_center().justify_center().gap(self.u(4.))
            .min_h(self.u(98.)).child(self.avatar("Alex", 40., true))
            .child(div().flex().items_center().gap(self.u(5.))
                .child(self.label("Alex", 12.).w_full()).child(self.icon(MIC)).child(self.icon(HEADPHONES)))
    }
}

/// Shared miniature for both the catalog and editor. It uses the same theme
/// surface and frame resolvers as the workspace, but never real account data.
fn aero_poster() -> std::sync::Arc<gpui::Image> {
    static POSTER: std::sync::OnceLock<std::sync::Arc<gpui::Image>> = std::sync::OnceLock::new();
    POSTER.get_or_init(|| std::sync::Arc::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Jpeg, include_bytes!("../../../assets/themes/aero.jpg").to_vec()
    ))).clone()
}

fn workspace_scale(width: f32, preferred_scale: f32) -> f32 {
    (width / 400.).min(preferred_scale).max(0.01)
}

pub(super) fn workspace_scene(document: &Document, dark: bool, width: f32, preferred_scale: f32) -> Div {
    let scale = workspace_scale(width, preferred_scale);
    let scene = Scene { doc: document, dark, scale };
    let radius = scene.radius(document.geometry.large_radius, 160.);
    let inset = scene.u(6.).max(px(corner_inset(f32::from(radius))));
    // A taller tab strip uses space inside the preview instead of moving
    // the title, description and actions below the preview.
    let height = if preferred_scale < 0.7 { 324. } else { 394. };
    div().w(px(width)).min_w(px(0.)).h(scene.u(height))
        .flex_shrink_0().flex().flex_col().gap(scene.u(4.)).p(inset)
        .rounded(radius).overflow_hidden().border_1().border_color(scene.color("border"))
        .when(scene.bash(), |frame| frame.font_family(themes::bash::FONT))
        .text_color(scene.color("text"))
        .bg(themes::surface_for(Surface::Canvas, document, dark))
        .when(document.id == "frutiger-aero", |frame| frame.relative().child(
            gpui::img(aero_poster()).absolute().inset_0().size_full().rounded(radius)
                .object_fit(gpui::ObjectFit::Cover).opacity(0.55)
        ))
        .when(document.geometry.shadows && scale >= 0.7, |frame| frame.shadow_lg())
        .child(div().h(scene.u(27.)).flex_shrink_0().flex().items_center().justify_between()
            .rounded(scene.shape(27.)).px(scene.u(6.).max(px(corner_inset(f32::from(scene.shape(27.))))))
            .bg(themes::surface_for(Surface::Toolbar, document, dark))
            .child(scene.label(if scene.bash() { "bash - postline:~/Community" } else { "Postline" }, 12.).font_weight(FontWeight::SEMIBOLD))
            .child(scene.label("−  □  ×", 11.).text_color(scene.color("muted"))))
        .child(scene.tabs())
        .child(div().flex().flex_1().min_h(px(0.)).min_w(px(0.)).gap(scene.u(6.))
            .when(document.layout.positions.navigation == Side::Right, |row| row.flex_row_reverse())
            .child(scene.navigation(false).w(scene.u(150.)).flex_shrink_0())
            .child(scene.conversation(false)))
}

/// Layout-specific examples use the actual workspace's width budgeting and
/// ordering rather than the fixed proportions of the artwork miniature.
pub(super) fn layout_scenes(document: &Document, dark: bool, viewport_width: f32) -> Div {
    use crate::appearance::Panel;
    use crate::workspace::panels::{PanelLayout, RAIL_WIDTH};
    use themes::Column;
    let scene = Scene { doc: document, dark, scale: 0.52 };
    let width = viewport_width.max(1.);
    let radius = scene.radius(document.geometry.large_radius, 160.);
    let sample = |home: bool| {
        let members = !home && document.layout.positions.members_at_width(width);
        let panel = if home { Panel::Conversations } else { Panel::Channels };
        let layout = PanelLayout::for_window(width, document.layout.widths, panel, members);
        div().w_full().min_w(px(0.)).flex_shrink_0().flex().flex_col().gap_1()
            .child(div().text_sm().child(tr(if home { "themes.preview_home_layout" } else { "themes.preview_server_layout" })))
            .child(div().w_full().min_w(px(0.)).h(scene.u(255.)).flex().gap(scene.u(4.))
                .rounded(radius).overflow_hidden().border_1().border_color(scene.color("border"))
                .p(scene.u(6.).max(px(corner_inset(f32::from(radius)))))
                .when(scene.bash(), |frame| frame.font_family(themes::bash::FONT))
                .text_color(scene.color("text")).bg(themes::surface_for(Surface::Canvas, document, dark))
                .children(themes::columns(document.layout.positions, members).into_iter().filter_map(|column| {
                    Some(match column {
                        Column::Navigation => scene.navigation(home).w(gpui::relative(((layout.left + RAIL_WIDTH) / width).clamp(0., 1.))).flex_shrink_0(),
                        Column::Members => scene.members().w(gpui::relative((layout.right / width).clamp(0., 1.))).flex_shrink_0(),
                        Column::Center => if home { scene.friends() } else { scene.conversation(false) },
                        Column::NavigationHandle | Column::MembersHandle => return None,
                    })
                })))
    };
    div().w_full().min_w(px(0.)).flex().flex_col().gap_3().child(sample(false)).child(sample(true))
}

pub(super) fn frame_samples(document: &Document, dark: bool) -> Div {
    let scene = Scene { doc: document, dark, scale: 0.85 };
    div().min_w(px(0.)).flex().flex_col().gap_3().text_color(scene.color("text"))
        .children(FrameTarget::ALL.map(|target| {
            let example = match target {
                FrameTarget::Navigation => scene.navigation(false).min_h(scene.u(210.)),
                FrameTarget::Members => scene.members(),
                FrameTarget::Dock => scene.account(true),
                FrameTarget::VoiceTile => scene.voice_tile(),
                FrameTarget::VoiceChat => scene.frame(target, 140.).min_h(scene.u(200.)).flex().flex_col()
                    .child(scene.conversation(true)),
            };
            div().w_full().min_w(px(0.)).flex().flex_col().gap_1()
                .child(div().text_sm().child(target.label()))
                .child(example)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn miniature_uses_its_own_width() {
        assert_eq!(workspace_scale(120., 0.85), 0.3);
        assert_eq!(workspace_scale(400., 0.85), 0.85);
        assert_eq!(workspace_scale(400., 0.46), 0.46);
    }

    #[test]
    fn scaled_corners_preserve_square_and_round_geometry() {
        assert_eq!(fitted_radius(0., 0.46, 12.), 0.);
        assert_eq!(fitted_radius(24., 0.5, 40.), 12.);
        assert_eq!(fitted_radius(32., 0.5, 10.), 5.);
    }

    #[test]
    fn inset_keeps_child_corner_inside_parent_arc() {
        for radius in 0..=64 {
            let r = radius as f32;
            let inset = corner_inset(r);
            let distance = (2. * (r - inset).powi(2)).sqrt();
            assert!(distance <= r + 0.001);
        }
    }
}
