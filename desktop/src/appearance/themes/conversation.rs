//! Shared by live conversations, the gallery and the theme editor.
use super::*;
use gpui::{div, prelude::*, px, Div};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ConversationDesign {
    #[default]
    Classic,
    Notebook,
    Glass,
    Timeline,
    Letter,
    Console,
    Prism,
    Ledger,
    Atelier,
    Bash,
}

impl ConversationDesign {
    pub const ALL: [Self; 10] = [
        Self::Classic,
        Self::Notebook,
        Self::Glass,
        Self::Timeline,
        Self::Letter,
        Self::Console,
        Self::Prism,
        Self::Ledger,
        Self::Atelier,
        Self::Bash,
    ];

    pub fn label(self) -> &'static str {
        tr(match self {
            Self::Bash => "themes.design.bash",
            Self::Classic => "themes.design.classic",
            Self::Notebook => "themes.design.notebook",
            Self::Glass => "themes.design.glass",
            Self::Timeline => "themes.design.timeline",
            Self::Letter => "themes.design.letter",
            Self::Console => "themes.design.console",
            Self::Prism => "themes.design.prism",
            Self::Ledger => "themes.design.ledger",
            Self::Atelier => "themes.design.atelier",
        })
    }

    pub fn current(cx: &App) -> Self {
        cx.global::<ThemeLibrary>().effective_ref().geometry.design
    }

    pub fn time_column(self) -> bool {
        matches!(self, Self::Console | Self::Ledger | Self::Bash)
    }

    pub fn clock_width(self) -> f32 {
        if self == Self::Bash {
            72.
        } else if self == Self::Console {
            58.
        } else {
            42.
        }
    }

    pub fn time_format(self) -> &'static str {
        if self == Self::Bash {
            "[%H:%M:%S]"
        } else if self == Self::Console {
            "%H:%M:%S"
        } else {
            "%H:%M"
        }
    }

    pub fn default_message_style(self) -> MessageStyle {
        match self {
            Self::Glass | Self::Letter | Self::Prism => MessageStyle::Bubbles,
            _ => MessageStyle::Inline,
        }
    }

    pub fn day(
        self,
        label: String,
        fill: Hsla,
        accent: Hsla,
        text: Hsla,
        radius: gpui::Pixels,
        decorate: impl FnOnce(Div) -> Div,
    ) -> Div {
        let row = div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .px_3()
            .py_2();
        let badge = decorate(div().relative().min_w(px(0.)).max_w_full().truncate())
            .text_xs()
            .text_color(text)
            .whitespace_nowrap()
            .px_2()
            .py_1()
            .rounded(radius);
        let rule = || {
            div()
                .flex_1()
                .min_w(px(0.))
                .h(px(1.))
                .bg(accent.opacity(0.38))
        };
        match self {
            Self::Bash => row.child(badge.text_color(accent).child(format!("---[ {label} ]---"))),
            Self::Console => row
                .justify_start()
                .child(badge.text_color(accent).child(format!("[ {label} ]")))
                .child(rule()),
            Self::Ledger => row
                .bg(fill.opacity(0.65))
                .justify_start()
                .child(badge.child(label)),
            Self::Notebook => row.child(rule()).child(badge.child(label)),
            Self::Timeline => row
                .child(rule())
                .child(
                    badge
                        .rounded_full()
                        .bg(fill)
                        .border_1()
                        .border_color(accent)
                        .child(label),
                )
                .child(rule()),
            Self::Atelier => row
                .child(rule())
                .child(badge.border_x_1().border_color(accent).child(label))
                .child(rule()),
            Self::Letter => row.child(badge.text_color(accent).italic().child(label)),
            Self::Glass | Self::Prism => row.child(
                self.bubble_card(badge, fill, accent, false)
                    .rounded_full()
                    .child(label),
            ),
            Self::Classic => row.child(badge.bg(fill).child(label)),
        }
    }

    // Paint the highlight on the surface itself so it follows its full bounds
    // and corner radii, independent of label width or content padding.
    pub fn glossy_fill(self, fill: Hsla, strength: f32) -> Background {
        if self != Self::Glass {
            return fill.into();
        }
        let mut highlight = fill.blend(gpui::white().opacity(strength));
        highlight.a = fill.a;
        linear_gradient(
            180.,
            linear_color_stop(highlight, 0.),
            linear_color_stop(fill, 0.42),
        )
        .into()
    }

    pub fn bubble_card(self, card: Div, fill: Hsla, accent: Hsla, outgoing: bool) -> Div {
        let background: Background = match self {
            Self::Glass => self.glossy_fill(fill, 0.2),
            Self::Prism => linear_gradient(
                if outgoing { 125. } else { 235. },
                linear_color_stop(fill, 0.),
                linear_color_stop(fill.blend(accent.opacity(0.16)), 1.),
            )
            .into(),
            _ => fill.into(),
        };
        card.bg(background)
            .when(self == Self::Glass, |card| {
                card.relative()
                    .border_1()
                    .border_color(accent.opacity(0.48))
                    .shadow_sm()
            })
            .when(self == Self::Letter, |card| {
                card.border_color(accent.opacity(0.65))
                    .when(outgoing, |card| card.border_r_2())
                    .when(!outgoing, |card| card.border_l_2())
            })
            .when(self == Self::Prism, |card| {
                card.border_1().border_color(accent.opacity(0.45))
            })
    }

    pub fn decorate_body(
        self,
        body: Div,
        scale: f32,
        border: Hsla,
        accent: Hsla,
        first: bool,
        last: bool,
    ) -> Div {
        match self {
            Self::Notebook => body
                .border_l_1()
                .border_color(border)
                .pl(px(9. * scale))
                .when(last, |b| b.border_b_1().pb(px(5. * scale))),
            Self::Timeline => body
                .relative()
                .border_l_1()
                .border_color(accent.opacity(0.5))
                .pl(px(12. * scale))
                .when(first, |b| {
                    b.child(
                        div()
                            .absolute()
                            .left(px(1. * scale))
                            .top(px(7. * scale))
                            .size(px(7. * scale))
                            .rounded_full()
                            .bg(accent),
                    )
                }),
            Self::Ledger => body.border_l_1().border_color(border).pl(px(8. * scale)),
            Self::Atelier => body
                .border_x_1()
                .border_color(border)
                .px(px(10. * scale))
                .when(first, |b| b.border_t_1().pt(px(6. * scale)))
                .when(last, |b| b.border_b_1().pb(px(6. * scale))),
            _ => body,
        }
    }

    pub fn composer(self, bar: Div, accent: Hsla, border: Hsla, scale: f32) -> Div {
        match self {
            Self::Notebook => bar.border_b_2().border_color(accent),
            Self::Bash => bar.border_1().border_color(border).child(
                div()
                    .flex_shrink_0()
                    .line_height(px(30. * scale))
                    .text_color(accent)
                    .child("$_"),
            ),
            Self::Console => bar.border_l_2().border_color(accent).child(
                div()
                    .text_color(accent)
                    .line_height(px(30. * scale))
                    .text_size(px(14. * scale))
                    .child(">"),
            ),
            Self::Ledger => bar.border_t_1().border_color(border),
            Self::Glass => bar
                .relative()
                .border_1()
                .border_color(accent.opacity(0.6))
                .shadow_sm(),
            Self::Letter => bar.border_1().border_color(border).child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(30. * scale))
                    .child(
                        div()
                            .w(px(3. * scale))
                            .h(px(18. * scale))
                            .rounded_full()
                            .bg(accent),
                    ),
            ),
            Self::Prism => bar
                .border_1()
                .border_color(accent.opacity(0.65))
                .shadow_md(),
            Self::Timeline | Self::Atelier | Self::Classic => bar.border_1().border_color(border),
        }
    }

    pub fn selection<T: ParentElement + Styled>(
        self,
        row: T,
        fill: Hsla,
        accent: Hsla,
        scale: f32,
    ) -> T {
        let row = row.bg(self.glossy_fill(fill, 0.36));
        let marker = div().absolute().bg(accent);
        let marker = match self {
            Self::Classic => marker
                .left(px(scale))
                .top(gpui::relative(0.22))
                .bottom(gpui::relative(0.22))
                .w(px(3. * scale))
                .rounded_full(),
            Self::Notebook | Self::Ledger => marker
                .left(gpui::relative(0.08))
                .right(gpui::relative(0.08))
                .bottom(px(scale))
                .h(px(scale.max(1.))),
            Self::Glass | Self::Bash => return row,
            Self::Prism => marker
                .left(gpui::relative(0.1))
                .right(gpui::relative(0.1))
                .top(px(scale))
                .h(px(2. * scale))
                .rounded_full(),
            Self::Timeline | Self::Letter => marker
                .left(px(scale))
                .top(gpui::relative(0.5))
                .mt(px(-2.5 * scale))
                .size(px(5. * scale))
                .rounded_full(),
            Self::Console => {
                return row.child(
                    div()
                        .absolute()
                        .left(px(scale))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .text_size(px(10. * scale))
                        .text_color(accent)
                        .child(">"),
                )
            }
            Self::Atelier => marker
                .left(px(scale))
                .top(px(5. * scale))
                .bottom(px(5. * scale))
                .rounded_full()
                .w(px(4. * scale)),
        };
        row.child(marker)
    }
}
