use super::*;
use crate::appearance::wallpaper::{self, Region, Wallpaper};

impl Workspace {
    pub(in crate::workspace) fn wallpaper_card(&self, cx: &Context<Self>) -> gpui::Div {
        let state = cx.global::<Wallpaper>();
        let busy = state.busy || cx.global::<ThemeLibrary>().pending;
        let options = state.options;
        let theme = Theme::global(cx);
        let has_image = state.image.is_some();
        let mut card = super::super::modals::settings_card(
            format!(
                "{} · {}",
                tr("wallpaper.title"),
                cx.global::<ThemeLibrary>().effective_ref().name
            ),
            Some(tr("wallpaper.hint")),
            cx,
        );
        if has_image {
            card = card
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(174.))
                        .flex_shrink_0()
                        .rounded(theme.radius)
                        .overflow_hidden()
                        .bg(theme.colors.background)
                        .children(wallpaper::layer("wallpaper-preview", theme.radius, cx))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .h(px(28.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_xs()
                                        .rounded_tl(theme.radius).rounded_tr(theme.radius)
                                        .bg(Region::Toolbar.surface(cx))
                                        .child("Postline"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .min_h(px(0.))
                                        .child(
                                            div()
                                                .w(px(32.))
                                                .flex_shrink_0()
                                                .rounded_bl(theme.radius)
                                                .bg(Region::Rail.surface(cx))
                                                .flex()
                                                .flex_col()
                                                .items_center()
                                                .pt_2()
                                                .gap_2()
                                                .children(["P", "+"].map(|text| {
                                                    div()
                                                        .size(px(22.))
                                                        .rounded_full()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .text_xs()
                                                        .bg(theme.colors.accent)
                                                        .child(text)
                                                })),
                                        )
                                        .child(
                                            div()
                                                .w(gpui::relative(0.21))
                                                .bg(Region::Navigation.surface(cx))
                                                .flex()
                                                .flex_col()
                                                .justify_between()
                                                .p_1()
                                                .text_xs()
                                                .child(div().truncate().child("# general"))
                                                .child(
                                                    div()
                                                        .p_1()
                                                        .rounded(theme.radius)
                                                        .bg(Region::Dock
                                                            .tint(theme.colors.background, cx))
                                                        .truncate()
                                                        .child("Alex"),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .bg(Region::Canvas.surface(cx))
                                                .flex()
                                                .flex_col()
                                                .justify_end()
                                                .p_2()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .child("Alex"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .line_clamp(2)
                                                        .child(tr("wallpaper.sample")),
                                                )
                                                .child(
                                                    div()
                                                        .rounded(theme.radius)
                                                        .p_1()
                                                        .bg(Region::Composer
                                                            .tint(theme.colors.muted, cx))
                                                        .text_xs()
                                                        .truncate()
                                                        .child("+   …"),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .w(gpui::relative(0.17))
                                                .rounded_br(theme.radius)
                                                .bg(Region::Members.surface(cx))
                                                .p_2()
                                                .text_xs()
                                                .truncate()
                                                .child("Alex"),
                                        ),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(div().text_sm().child(tr("wallpaper.intensity")))
                        .child(controls::segmented_control(
                            "wallpaper-strength",
                            [
                                ("10%", 10),
                                ("25%", 25),
                                ("40%", 40),
                                ("55%", 55),
                                ("75%", 75),
                                ("100%", 100),
                            ]
                            .map(|(label, n)| (label, options.wallpaper_strength == n)),
                            cx,
                            |index, button| {
                                button.disabled(busy).on_click(cx.listener(move |_, _, _, cx| {
                                    wallpaper::set_options(cx, |o| {
                                        o.wallpaper_strength = [10, 25, 40, 55, 75, 100][index]
                                    });
                                    cx.refresh_windows();
                                }))
                            },
                        ))
                        .child(controls::segmented_control(
                            "wallpaper-fit",
                            [
                                (tr("wallpaper.fill"), !options.wallpaper_fit),
                                (tr("wallpaper.fit"), options.wallpaper_fit),
                            ],
                            cx,
                            |index, button| {
                                button.disabled(busy).on_click(cx.listener(move |_, _, _, cx| {
                                    wallpaper::set_options(cx, |o| o.wallpaper_fit = index == 1);
                                    cx.refresh_windows();
                                }))
                            },
                        )),
                );
        }
        card = card
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("pick-wallpaper")
                            .primary()
                            .disabled(busy)
                            .label(tr(if state.busy {
                                "common.loading"
                            } else if has_image {
                                "wallpaper.replace"
                            } else {
                                "wallpaper.choose"
                            }))
                            .on_click(cx.listener(|_, _, _, cx| {
                                wallpaper::choose(cx);
                                cx.notify();
                            })),
                    )
                    .when(wallpaper::has_loop(cx), |row| row.child(
                        controls::segmented_control("aero-motion", [
                            (tr("wallpaper.still"), options.still),
                            (tr("wallpaper.animated"), !options.still),
                        ], cx, |index, button| {
                            button.disabled(busy).on_click(cx.listener(move |_, _, _, cx| {
                                wallpaper::set_options(cx, |o| o.still = index == 0);
                                cx.refresh_windows();
                            }))
                        })
                    ))
                    .when(wallpaper::can_restore_aero(cx), |row| row.child(
                        Button::new("restore-aero").ghost().disabled(busy)
                            .label(tr("wallpaper.restore_aero"))
                            .on_click(cx.listener(|_, _, _, cx| {
                                wallpaper::restore_aero(cx);
                                cx.notify();
                            }))
                    ))
                    .when(has_image || state.error.is_some(), |row| {
                        row.child(
                            Button::new("clear-wallpaper")
                                .ghost()
                                .disabled(busy)
                                .label(tr("wallpaper.remove"))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    wallpaper::remove(cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .children(state.error.iter().map(|message| {
                div()
                    .text_sm()
                    .text_color(theme.colors.danger)
                    .child(message.clone())
            }));
        if !has_image {
            return card;
        }
        card.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(theme.colors.border)
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(tr("wallpaper.transparency")),
                )
                .child(
                    Button::new("reset-transparency")
                        .ghost()
                        .label(tr("common.reset"))
                        .disabled(busy || options.transparency == wallpaper::DEFAULT_TRANSPARENCY)
                        .on_click(cx.listener(|_, _, _, cx| {
                            wallpaper::set_options(cx, |o| {
                                o.transparency = wallpaper::DEFAULT_TRANSPARENCY
                            });
                            cx.refresh_windows();
                        })),
                ),
        )
        .children(Region::ALL.map(|region| {
            let current = options.transparency[region as usize];
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_1()
                .child(div().text_sm().child(tr(region.key())))
                .child(controls::segmented_control(
                    region.key(),
                    [
                        ("0%", 0),
                        ("25%", 25),
                        ("50%", 50),
                        ("75%", 75),
                        ("100%", 100),
                    ]
                    .map(|(label, n)| (label, current == n)),
                    cx,
                    |index, button| {
                        button.disabled(busy).on_click(cx.listener(move |_, _, _, cx| {
                            wallpaper::set_options(cx, |o| {
                                o.transparency[region as usize] = index as u8 * 25
                            });
                            cx.refresh_windows();
                        }))
                    },
                ))
        }))
    }
}
