use gpui::{div, prelude::*, px, Context, Focusable, StyledText, Window};
use gpui_component::Theme;

use crate::{appearance::themes::ThemeLibrary, locale::tr, server_icons::CLOSE};

use crate::workspace::{controls::icon_action, media_player::Surface, Workspace};

impl Workspace {
    pub(in crate::workspace) fn has_message_preview(&self, channel: &str, content: &str) -> bool {
        !content.trim().is_empty()
            || self.attachment_count(channel) > 0
            || self
                .embed_drafts
                .get(channel)
                .is_some_and(|cards| !cards.is_empty())
    }

    pub(in crate::workspace) fn message_preview_open(
        &self,
        surface: Surface,
        channel: &str,
    ) -> bool {
        self.message_preview
            .as_ref()
            .is_some_and(|(active_surface, active_channel)| {
                *active_surface == surface && active_channel == channel
            })
    }

    pub(in crate::workspace) fn toggle_message_preview(
        &mut self,
        surface: Surface,
        channel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.plugins.message_preview_enabled()
            || self.channel_id_on_surface(surface) != Some(channel)
            || self.editing_on(surface).is_some()
        {
            return;
        }
        let input = self.draft_input(surface).clone();
        if self.message_preview_open(surface, channel) {
            self.message_preview = None;
        } else if self.has_message_preview(channel, &input.read(cx).value()) {
            self.message_preview = Some((surface, channel.to_owned()));
        }
        input.focus_handle(cx).focus(window);
        cx.notify();
    }

    pub(in crate::workspace) fn clear_message_preview(&mut self, surface: Surface, channel: &str) {
        if self.message_preview_open(surface, channel) {
            self.message_preview = None;
        }
    }

    pub(in crate::workspace) fn message_preview_panel(
        &self,
        surface: Surface,
        channel: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let radius = theme.radius;
        let geometry = &cx.global::<ThemeLibrary>().effective_ref().geometry;
        let bubbles = !geometry.message_style.is_inline();
        let design = geometry.design;
        let user = self.display_user();
        let author = self
            .server_id_on_surface(surface)
            .and_then(|server| self.server_author_name(server, &user?.id))
            .or_else(|| user.map(|user| user.label()));
        let weak = cx.weak_entity();
        let close_channel = channel.to_owned();
        div()
            .flex()
            .flex_col()
            .rounded(radius)
            .overflow_hidden()
            .pb(px(crate::ui::corner_inset(f32::from(radius))))
            .border_1()
            .border_color(colors.border)
            .bg(colors.popover)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tr("messages.preview")),
                    )
                    .child(
                        icon_action("close-message-preview", tr("common.close"), CLOSE)
                            .size(px(26.))
                            .min_w(px(26.))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.toggle_message_preview(surface, &close_channel, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id("message-preview-content")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .max_h(px(240.))
                    .min_w(px(0.))
                    .overflow_y_scroll()
                    .px_3()
                    .pb_3()
                    .when_some(author, |body, name| {
                        if design == crate::appearance::themes::ConversationDesign::Bash && !bubbles {
                            return body.child(div().text_sm().text_color(colors.primary).truncate()
                                .child(format!("{name}$")));
                        }
                        body.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(self.person_avatar(
                                    name,
                                    user.and_then(|user| user.avatar_url.as_deref()),
                                    px(24.),
                                    weak.clone(),
                                ))
                                .child(div().text_sm().truncate().child(name.to_owned())),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .min_w(px(0.))
                            .when(bubbles, |body| {
                                design.bubble_card(body, colors.list_active, colors.primary, true).rounded(radius).px_3().py_2()
                            })
                            .when(!bubbles, |body| design.decorate_body(body, 1., colors.border, colors.primary, true, true))
                            .when(!text.trim().is_empty(), |body| {
                                body.child(
                                    div()
                                        .w_full()
                                        .min_w(px(0.))
                                        .whitespace_normal()
                                        .child(StyledText::new(text.to_owned())),
                                )
                            })
                            .children(
                                self.embed_drafts
                                    .get(channel)
                                    .into_iter()
                                    .flatten()
                                    .enumerate()
                                    .map(|(index, embed)| {
                                        crate::workspace::embeds::render_embed(
                                            embed,
                                            &format!("composer-preview-embed-{index}"),
                                            weak.clone(),
                                            None,
                                            None,
                                        )
                                    }),
                            )
                            .child(self.attachment_strip(channel, cx)),
                    ),
            )
    }
}
