//! Embed drafts stay local until the normal composer sends the message.
mod color;
mod image;
use super::{controls::icon_action, media_player::Surface, modals::ModalContent, Workspace};
use crate::ui::controls::Button;
use crate::{locale::tr, server_icons};
use gpui::prelude::*;
use gpui::{
    div, px, rgb, App, AppContext, Context, Entity, IntoElement, RenderOnce, SharedString, Window,
};
use gpui_component::{
    button::ButtonVariants,
    input::{Input, InputEvent, InputState},
    text::TextView,
    Disableable, Theme,
};
use postline_core::{Embed, EmbedAuthor, EmbedField, EmbedFooter};

const LABELS: [&str; 10] = [
    "embeds.fields.title",
    "embeds.fields.description",
    "embeds.fields.title_url",
    "embeds.fields.image_url",
    "embeds.fields.thumbnail_url",
    "embeds.fields.card_author",
    "embeds.fields.author_url",
    "embeds.fields.author_icon_url",
    "embeds.fields.footer",
    "embeds.fields.footer_icon_url",
];
struct FieldInputs {
    name: Entity<InputState>,
    value: Entity<InputState>,
    inline: bool,
}
struct CardInputs {
    inputs: Vec<Entity<InputState>>,
    color: Entity<InputState>,
    picker_open: bool,
    picker_position: Option<gpui::Point<gpui::Pixels>>,
    picker_hue: f32,
    fields: Vec<FieldInputs>,
    timestamp: Option<String>,
}
pub(super) struct EmbedEditor {
    channel: String,
    message: Option<u64>,
    cards: Vec<CardInputs>,
    active: usize,
    pending: bool,
    error: Option<String>,
}
fn input(
    value: &str,
    multiline: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<InputState> {
    let state = cx.new(|cx| {
        let state = InputState::new(window, cx).default_value(value.to_owned());
        if multiline {
            state.auto_grow(2, 6)
        } else {
            state
        }
    });
    cx.subscribe(&state, |view, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            if let Some(editor) = &mut view.embed_editor {
                editor.error = None;
            }
            cx.notify();
        }
    })
    .detach();
    state
}
impl CardInputs {
    fn new(card: &Embed, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let values = [
            card.title.as_deref(),
            card.description.as_deref(),
            card.url.as_deref(),
            card.image_url.as_deref(),
            card.thumbnail_url.as_deref(),
            card.author.as_ref().map(|a| a.name.as_str()),
            card.author.as_ref().and_then(|a| a.url.as_deref()),
            card.author.as_ref().and_then(|a| a.icon_url.as_deref()),
            card.footer.as_ref().map(|a| a.text.as_str()),
            card.footer.as_ref().and_then(|a| a.icon_url.as_deref()),
        ];
        let inputs = values
            .iter()
            .enumerate()
            .map(|(i, value)| input(value.unwrap_or(""), i == 1, window, cx))
            .collect();
        let color = input(
            &format!("#{:06X}", card.color.unwrap_or(0x9c859b)),
            false,
            window,
            cx,
        );
        let fields = card
            .fields
            .iter()
            .map(|f| FieldInputs {
                name: input(&f.name, false, window, cx),
                value: input(&f.value, true, window, cx),
                inline: f.inline,
            })
            .collect();
        Self {
            inputs,
            color,
            picker_open: false,
            picker_position: None,
            picker_hue: 0.,
            fields,
            timestamp: card.timestamp.clone(),
        }
    }
    fn valid(&self, cx: &App) -> bool {
        let filled = |i: usize| !self.inputs[i].read(cx).value().trim().is_empty();
        color::color_value(self, cx).is_some()
            && self.card(cx).valid()
            && (filled(5) || (!filled(6) && !filled(7)))
            && (filled(8) || !filled(9))
    }
    fn card(&self, cx: &App) -> Embed {
        let value = |i: usize| {
            let s = self.inputs[i].read(cx).value().to_string();
            (!s.trim().is_empty()).then_some(s)
        };
        let color = color::color_value(self, cx);
        Embed {
            title: value(0),
            description: value(1),
            url: value(2),
            image_url: value(3),
            thumbnail_url: value(4),
            author: value(5).map(|name| EmbedAuthor {
                name,
                url: value(6),
                icon_url: value(7),
            }),
            footer: value(8).map(|text| EmbedFooter {
                text,
                icon_url: value(9),
            }),
            color,
            timestamp: self.timestamp.clone(),
            fields: self
                .fields
                .iter()
                .map(|f| EmbedField {
                    name: f.name.read(cx).value().to_string(),
                    value: f.value.read(cx).value().to_string(),
                    inline: f.inline,
                })
                .collect(),
        }
    }
}
impl Workspace {
    pub(super) fn can_create_embeds(&self) -> bool {
        self.can_create_embeds_on(Surface::History)
    }

    pub(super) fn can_create_embeds_on(&self, surface: Surface) -> bool {
        let Some(channel) = self.channel_id_on_surface(surface) else { return false; };
        let server = self.server_id_on_surface(surface);
        self.channel_config(channel, server).is_some_and(|channel| {
            server.is_none() || channel.can_create_embeds
                || self.is_server_owner(server)
        })
    }

    pub(super) fn open_embed_editor_on(
        &mut self,
        surface: Surface,
        message: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_create_embeds_on(surface) || self.edit_pending(surface)
            || (message.is_none() && self.editing_on(surface).is_some())
        {
            return;
        }
        let Some(channel) = self.channel_id_on_surface(surface).map(str::to_owned) else {
            return;
        };
        let cards = match message {
            Some(id) => match self.own_message(id) {
                Some(m) => m.embeds.clone(),
                None => return,
            },
            None => self.embed_drafts.get(&channel).cloned().unwrap_or_default(),
        };
        let cards = if cards.is_empty() {
            vec![Embed::default()]
        } else {
            cards
        };
        let inputs = cards
            .iter()
            .map(|card| CardInputs::new(card, window, cx))
            .collect();
        self.open_modal(ModalContent::EmbedEditor, window, cx);
        self.embed_editor = Some(EmbedEditor {
            channel,
            message,
            cards: inputs,
            active: 0,
            pending: false,
            error: None,
        });
        cx.notify();
    }
    pub(super) fn edit_message_embeds(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_embed_editor_on(Surface::History, Some(id), window, cx);
    }
    pub(super) fn embed_busy(&self) -> bool {
        self.embed_editor.as_ref().is_some_and(|e| e.pending)
    }
    fn add_embed_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self
            .embed_editor
            .as_ref()
            .filter(|e| !e.pending && e.cards[e.active].fields.len() < 25)
        else {
            return;
        };
        let active = e.active;
        let field = FieldInputs {
            name: input("", false, window, cx),
            value: input("", true, window, cx),
            inline: false,
        };
        self.embed_editor.as_mut().unwrap().cards[active]
            .fields
            .push(field);
        cx.notify();
    }
    fn apply_embed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.embed_editor.as_ref().filter(|e| !e.pending) else {
            return;
        };
        let cards: Vec<_> = editor.cards.iter().map(|c| c.card(cx)).collect();
        if !editor.cards.iter().all(|c| c.valid(cx))
            || cards.iter().map(Embed::text_len).sum::<usize>() > 6000
        {
            return;
        }
        let channel = editor.channel.clone();
        let Some(id) = editor.message else {
            self.embed_drafts.insert(channel, cards);
            self.schedule_draft_save(cx);
            self.close_modal(window, cx);
            cx.notify();
            return;
        };
        let Some(session) = self.session.clone() else {
            return;
        };
        let api = self.api.clone();
        let sequence = self.modal_sequence;
        self.embed_editor.as_mut().unwrap().pending = true;
        let request = self
            .runtime
            .spawn(async move { api.edit_embeds(&session, id, &cards).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.modal_sequence != sequence {
                    return;
                }
                if let Some(editor) = &mut view.embed_editor {
                    editor.pending = false;
                    match result {
                        Ok(Ok(())) => view.close_modal(window, cx),
                        Ok(Err(e)) => editor.error = Some(e.to_string()),
                        Err(e) => editor.error = Some(e.to_string()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn embed_draft_strip(
        &self,
        surface: Surface,
        channel: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cards = self.embed_drafts.get(channel);
        let channel = channel.to_owned();
        let sending = self.edit_pending(surface);
        div()
            .flex()
            .gap_2()
            .items_center()
            .when_some(cards, |strip, cards| {
                strip
                    .child(div().flex_1().min_w(px(0.)).truncate().text_sm().child(
                        crate::locale::tf!(
                                "embeds.draft_summary",
                                count = crate::locale::number(cards.len() as u64),
                                title = cards
                                    .first()
                                    .and_then(|c| c.title.as_deref())
                                    .unwrap_or(tr("embeds.card"))
                            ),
                    ))
                    .child(
                        icon_action("edit-embed-draft", tr("common.edit_2"), server_icons::EDIT)
                            .disabled(sending)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.open_embed_editor_on(surface, None, w, cx);
                            })),
                    )
                    .child(
                        icon_action(
                            "remove-embed-draft",
                            tr("embeds.remove"),
                            server_icons::CLOSE,
                        )
                        .disabled(sending)
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.embed_drafts.remove(&channel);
                            v.schedule_draft_save(cx);
                            cx.notify();
                        })),
                    )
            })
    }
    pub(super) fn embed_editor_body(&self, width: f32, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let Some(editor) = &self.embed_editor else {
            return div();
        };
        let rem = f32::from(window.rem_size());
        let wide = width >= 780. + rem;
        let form_width = if wide { (width - rem) * 0.5 } else { width };
        let preview_width = if wide { width - rem - form_width } else { width };
        let form_content_width = (form_width - if wide { rem * 0.5 } else { 0. }).max(0.);
        let active = editor.active;
        let pending = editor.pending;
        let card = &editor.cards[active];
        let preview = card.card(cx);
        let count: usize = editor.cards.iter().map(|c| c.card(cx).text_len()).sum();
        let valid = editor.cards.iter().all(|c| c.valid(cx)) && count <= 6000;
        let nav = div()
            .flex()
            .items_center()
            .gap_1()
            .flex_wrap()
            .children(editor.cards.iter().enumerate().map(|(i, _)| {
                Button::new(("embed-tab", i))
                    .ghost()
                    .label((i + 1).to_string())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Some(e) = &mut v.embed_editor {
                            if i < e.cards.len() {
                                e.active = i;
                            }
                        }
                        cx.notify();
                    }))
            }))
            .child(
                icon_action("embed-add-card", tr("embeds.add_card"), server_icons::ADD)
                    .disabled(pending || editor.cards.len() >= 10)
                    .on_click(cx.listener(|v, _, w, cx| {
                        let card = CardInputs::new(&Embed::default(), w, cx);
                        if let Some(e) = &mut v.embed_editor {
                            if !e.pending && e.cards.len() < 10 {
                                e.cards.push(card);
                                e.active = e.cards.len() - 1;
                            }
                        }
                        cx.notify();
                    })),
            )
            .child(
                icon_action(
                    "embed-remove-card",
                    tr("embeds.remove_card"),
                    server_icons::CLOSE,
                )
                .disabled(pending || editor.cards.len() <= 1)
                .on_click(cx.listener(|v, _, _, cx| {
                    if let Some(e) = &mut v.embed_editor {
                        if !e.pending && e.cards.len() > 1 {
                            e.cards.remove(e.active);
                            e.active = e.active.min(e.cards.len() - 1);
                        }
                    }
                    cx.notify();
                })),
            );
        let form = div()
            .id("embed-form")
            .w(px(form_content_width)).flex_shrink_0()
            .min_w(px(form_content_width))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().child(tr("embeds.color")))
            .child(self.embed_color_picker(card, pending, cx))
            .children(card.inputs.iter().enumerate().map(|(i, state)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().child(format!(
                        "{} · {}/{}",
                        tr(LABELS[i]),
                        state.read(cx).value().chars().count(),
                        match i {
                            0 | 5 => 256,
                            1 => 4096,
                            _ => 2048,
                        }
                    )))
                    .child(Input::new(state).disabled(pending))
            }))
            .child(
                Button::new("embed-timestamp")
                    .ghost()
                    .label(if card.timestamp.is_some() {
                        tr("embeds.timestamp")
                    } else {
                        tr("embeds.timestamp_2")
                    })
                    .disabled(pending)
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(e) = &mut v.embed_editor {
                            let c = &mut e.cards[e.active];
                            c.timestamp = if c.timestamp.is_some() {
                                None
                            } else {
                                Some(chrono::Utc::now().to_rfc3339())
                            };
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(tr("embeds.fields")),
            )
            .children(card.fields.iter().enumerate().map(|(i, f)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_1()
                    .border_color(colors.border)
                    .p_2()
                    .child(div().text_sm().child(format!(
                        "{} · {}/256",
                        tr("common.name"),
                        f.name.read(cx).value().chars().count()
                    )))
                    .child(Input::new(&f.name).disabled(pending))
                    .child(div().text_sm().child(format!(
                        "{} · {}/1024",
                        tr("embeds.value"),
                        f.value.read(cx).value().chars().count()
                    )))
                    .child(Input::new(&f.value).disabled(pending))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(
                                Button::new(("embed-inline", i))
                                    .ghost()
                                    .label(if f.inline {
                                        tr("embeds.inline")
                                    } else {
                                        tr("embeds.inline_2")
                                    })
                                    .disabled(pending)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Some(e) = &mut v.embed_editor {
                                            if let Some(f) = e.cards[e.active].fields.get_mut(i) {
                                                f.inline = !f.inline;
                                            }
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                icon_action(
                                    ("embed-remove-field", i),
                                    tr("embeds.remove_field"),
                                    server_icons::CLOSE,
                                )
                                .disabled(pending)
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        if let Some(e) = &mut v.embed_editor {
                                            if i < e.cards[e.active].fields.len() {
                                                e.cards[e.active].fields.remove(i);
                                            }
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
            }))
            .child(
                Button::new("embed-add-field")
                    .ghost()
                    .label(tr("embeds.add_field"))
                    .disabled(pending || card.fields.len() >= 25)
                    .on_click(cx.listener(|v, _, w, cx| v.add_embed_field(w, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .min_h(px(0.))
            .child(nav)
            .child(
                div()
                    .id("embed-editor-columns")
                    .flex()
                    .gap_4()
                    .w(px(width))
                    .flex_1().min_h(px(0.))
                    .when(!wide, |d| d.flex_col().overflow_y_scroll().overflow_x_hidden())
                    .child(div().id("embed-form-pane").w(px(form_width)).min_w(px(0.)).flex_shrink_0()
                        .flex().flex_col()
                        .when(wide, |d| d.h_full().min_h(px(0.)).overflow_y_scroll().overflow_x_hidden().pr_2())
                        .child(form))
                    .child(
                        div()
                            .id("embed-preview-pane")
                            .w(px(preview_width)).flex_shrink_0()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .when(wide, |d| d.h_full().min_h(px(0.)).overflow_y_scroll().overflow_x_hidden())
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(tr("embeds.preview")),
                            )
                            .child(render_embed(
                                &preview,
                                "embed-live-preview",
                                cx.entity().downgrade(),
                                None,
                                None,
                            )),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(if valid {
                        colors.muted_foreground
                    } else {
                        colors.danger
                    })
                    .child(format!(
                        "{count}/6000 · {}",
                        tr("embeds.up_to_10_cards_up_to_25_fields")
                    )),
            )
            .when(!valid && preview.text_len() > 0, |body| {
                body.child(
                    div()
                        .text_sm()
                        .text_color(colors.danger)
                        .child(tr("embeds.check_text_lengths_and_urls")),
                )
            })
            .children(editor.error.iter().map(|error| {
                div()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("embed-cancel")
                            .ghost()
                            .label(tr("common.cancel"))
                            .disabled(pending)
                            .on_click(cx.listener(|v, _, w, cx| v.close_modal(w, cx))),
                    )
                    .child(
                        Button::new("embed-apply")
                            .primary()
                            .label(if pending {
                                tr("common.saving")
                            } else if editor.message.is_some() {
                                tr("common.save")
                            } else {
                                tr("common.add")
                            })
                            .disabled(pending || !valid)
                            .on_click(cx.listener(|v, _, w, cx| v.apply_embed(w, cx))),
                    ),
            )
    }
}

#[derive(IntoElement)]
pub(super) struct EmbedCard {
    card: Embed,
    key: String,
    view: gpui::WeakEntity<Workspace>,
    message: Option<(Surface, u64)>,
    preview: Option<super::media_scheduler::Row>,
}
pub(super) fn render_embed(
    card: &Embed,
    key: &str,
    view: gpui::WeakEntity<Workspace>,
    message: Option<(Surface, u64)>,
    preview: Option<super::media_scheduler::Row>,
) -> EmbedCard {
    // The same renderer is used by the editor and message history.
    EmbedCard {
        card: card.clone(),
        key: key.into(),
        view,
        message,
        preview,
    }
}
fn escaped(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\n', "<br>")
}
pub(super) fn rich_html(value: &str) -> String {
    let mut options = markdown::Options::gfm();
    // Images use the bounded, asynchronous image cache, rather than inline HTML loaders.
    options.parse.constructs.label_start_image = false;
    markdown::to_html_with_options(value, &options).unwrap_or_else(|_| escaped(value))
}

impl RenderOnce for EmbedCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let card = self.card;
        let key = self.key;
        let view = self.view;
        let text = |suffix: &str, text: &str, window: &mut Window, cx: &mut App| {
            TextView::html(
                SharedString::from(format!("{key}-{suffix}")),
                escaped(text),
                window,
                cx,
            )
            .selectable(true)
        };
        let image = |url: &str, width: f32, height: f32| EmbedImage {
            source: url.into(),
            view: view.clone(),
            width,
            height,
            blurred: false,
            frame: None,
            inspect: if width >= 64. {
                Some(super::image_viewer::Source::new(
                    url,
                    tr("viewer.image"),
                    self.message,
                ).with_embed_slot(format!("{key}-{width}-{height}")))
            } else {
                None
            },
            preview: self.preview.clone(),
        };
        let valid_timestamp = card
            .timestamp
            .as_deref()
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok());
        let has_body = card.author.is_some()
            || card.title.is_some()
            || card.description.is_some()
            || !card.fields.is_empty()
            || card.image_url.is_some()
            || card.footer.is_some()
            || valid_timestamp.is_some();
        let mut body = div().flex().flex_col().gap_2().min_w(px(0.));
        if let Some(author) = &card.author {
            let mut row = div()
                .id(SharedString::from(format!("{key}-author-link")))
                .flex()
                .items_center()
                .gap_2()
                .text_sm();
            if let Some(url) = author
                .icon_url
                .as_deref()
                .filter(|u| postline_core::valid_url(u))
            {
                row = row.child(image(url, 20., 20.));
            }
            row = row.child(text("author", &author.name, window, cx));
            if let Some(url) = author.url.as_ref().filter(|u| postline_core::valid_url(u)) {
                let url = url.clone();
                row = row.cursor_pointer().on_click(move |_, _, cx| {
                    cx.open_url(&url);
                });
            }
            body = body.child(row);
        }
        if let Some(title) = &card.title {
            let mut title_view = div()
                .id(SharedString::from(format!("{key}-title-link")))
                .font_weight(gpui::FontWeight::BOLD)
                .child(text("title", title, window, cx));
            if let Some(url) = card.url.as_ref().filter(|u| postline_core::valid_url(u)) {
                let url = url.clone();
                title_view = title_view
                    .text_color(colors.link)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.open_url(&url);
                    });
            }
            body = body.child(title_view);
        }
        if let Some(description) = &card.description {
            body = body.child(
                TextView::html(
                    SharedString::from(format!("{key}-description")),
                    rich_html(description),
                    window,
                    cx,
                )
                .selectable(true),
            );
        }
        let mut fields = div().flex().flex_wrap().gap_3().w_full();
        for (i, field) in card.fields.iter().enumerate() {
            fields = fields.child(
                div()
                    .min_w(px(0.))
                    .w(if field.inline {
                        gpui::relative(0.30)
                    } else {
                        gpui::relative(1.)
                    })
                    .child(div().font_weight(gpui::FontWeight::MEDIUM).child(text(
                        &format!("field-{i}-name"),
                        &field.name,
                        window,
                        cx,
                    )))
                    .child(
                        TextView::html(
                            SharedString::from(format!("{key}-field-{i}-value")),
                            rich_html(&field.value),
                            window,
                            cx,
                        )
                        .selectable(true),
                    ),
            );
        }
        if !card.fields.is_empty() {
            body = body.child(fields);
        }
        if let Some(url) = card
            .image_url
            .as_deref()
            .filter(|u| postline_core::valid_url(u))
        {
            body = body.child(image(url, 440., 320.));
        }
        let mut footer = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(colors.muted_foreground);
        if let Some(f) = &card.footer {
            if let Some(url) = f
                .icon_url
                .as_deref()
                .filter(|u| postline_core::valid_url(u))
            {
                footer = footer.child(image(url, 20., 20.));
            }
            footer = footer.child(text("footer", &f.text, window, cx));
        }
        if let Some(ts) = valid_timestamp {
            footer = footer.child(crate::locale::date(
                &ts.with_timezone(&chrono::Local),
                crate::locale::DateStyle::MessageDateTime,
            ));
        }
        if card.footer.is_some() || valid_timestamp.is_some() {
            body = body.child(footer);
        }
        let card_view = div()
            .id(SharedString::from(key.clone()))
            .my_2()
            .max_w(px(560.))
            .min_w(px(0.))
            .p_3()
            .border_l_4()
            .rounded(Theme::global(cx).radius)
            .map(|mut d| {
                d.style().border_color = Some(rgb(card.color.unwrap_or(0x9c859b)).into());
                d
            })
            .bg(colors.muted)
            .text_sm()
            .flex()
            .items_start()
            .gap_3()
            .when(has_body, |row| row.child(body))
            .when_some(
                card.thumbnail_url
                    .as_deref()
                    .filter(|u| postline_core::valid_url(u)),
                |row, url| row.child(image(url, 72., 72.)),
            );
        div()
            .flex()
            .items_start()
            .min_w(px(0.))
            .w_full()
            .child(card_view)
    }
}

#[derive(IntoElement)]
pub(super) struct EmbedImage {
    pub(super) source: String,
    pub(super) view: gpui::WeakEntity<Workspace>,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) blurred: bool,
    /// Fixed render bounds for attachments (do not jump when the spoiler opens).
    pub(super) frame: Option<(f32, f32)>,
    pub(super) inspect: Option<super::image_viewer::Source>,
    pub(super) preview: Option<super::media_scheduler::Row>,
}
impl RenderOnce for EmbedImage {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let decode: fn(Vec<u8>) -> Option<std::sync::Arc<gpui::RenderImage>> = if self.blurred {
            crate::server_icons::decode_spoiler
        } else {
            crate::server_icons::decode_attachment
        };
        if self.preview.is_none() {
            let _ = self.view.update(cx, |view, cx| {
                view.prefetch_images([self.source.clone()], decode, cx);
            });
        }
        let (loaded, needed) = self.view.read_with(cx, |view, _| {
            let Ok(mut cache) = view.image_cache.lock() else { return (None, false); };
            (cache.get(&self.source, decode), cache.needs_preview(&self.source, decode))
        }).unwrap_or_default();
        let sample = self.preview.filter(|_| needed)
            .map(|row| row.image(self.source.clone(), self.blurred));
        let tracking = loaded.as_ref().and_then(|image| {
            let source = self.inspect.as_ref()?;
            let (registry, revision) = self.view.read_with(cx, |workspace, _|
                (workspace.media_anchors.clone(), workspace.account_revision)).ok()?;
            let key = source.anchor_key(revision)?;
            let dimensions = image.size(0);
            let aspect = u32::from(dimensions.width) as f32 / u32::from(dimensions.height) as f32;
            let hidden = registry.image_hidden(&key);
            Some((registry.observer(key, aspect), hidden))
        });
        let hidden = tracking.as_ref().is_some_and(|(_, hidden)| *hidden);
        let tracker = tracking.map(|(tracker, _)| tracker);
        let animation_id = format!("embed-animation-{}-{}", self.source, self.blurred);
        let (width, height) = self.frame.unwrap_or((self.width, self.height));
        let element = div()
            .relative()
            .w(px(width))
            .max_w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .map(|mut slot| {
                slot.style().aspect_ratio = Some(width / height);
                slot
            })
            .children(sample)
            .when_some(loaded, |slot, image| {
                if self.frame.is_some() {
                    slot.child(gpui::img(image)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(gpui::ObjectFit::Contain)
                        .rounded(crate::appearance::themes::media_radius(cx))
                        .opacity(if hidden { 0. } else { 1. })
                        .id(SharedString::from(animation_id)))
                        .children(tracker.map(super::media_transition::Tracker::element))
                } else {
                    slot.child(image::fitted(image, tracker, hidden, cx))
                }
            })
            .into_any_element();
        if let Some(source) = self.inspect {
            let open = source.clone();
            let open_view = self.view.clone();
            let menu_view = self.view;
            div()
                .id(gpui::SharedString::from(format!("image-{}", source.source)))
                .relative()
                .flex()
                .flex_col()
                .items_start()
                .min_w(px(0.))
                .max_w_full()
                .flex_shrink_0()
                .cursor_pointer()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let _ = open_view.update(cx, |view, cx| {
                        view.open_image_viewer(open.clone(), window, cx)
                    });
                })
                .on_mouse_down(gpui::MouseButton::Right, move |event, window, cx| {
                    cx.stop_propagation();
                    let _ = menu_view.update(cx, |view, cx| {
                        view.open_image_menu(source.clone(), event.position, window, cx)
                    });
                })
                .child(element)
                .into_any_element()
        } else {
            element
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rich_text_formats_without_executable_html_or_inline_images() {
        let html = super::rich_html("**Bold** and ~~struck~~ [unsafe](javascript:alert) <script>x</script> ![image](https://example.org/a.png)");
        assert!(html.contains("<strong>Bold</strong>"));
        assert!(!html.contains("<script>"));
        assert!(!html.contains("href=\"javascript:"));
        assert!(!html.contains("<img"));
    }
}
