use std::sync::OnceLock;

use gpui::{
    div, img, prelude::*, px, AppContext, Context, Entity, Pixels, Point, RenderImage, Window,
};
use gpui_component::{
    button::ButtonVariants,
    input::{Input, InputState},
    Selectable,
};

use super::{media_player::Surface, Workspace};
use crate::{
    appearance::AppearancePreferences,
    locale::tr,
    ui::{
        controls::Button,
        motion::{popup_scale, Motion},
        popup::{Kind, Style},
    },
};

const EMOJI: &[(&str, &str)] = &[
    ("😀", "picker.smile"),
    ("😂", "picker.laugh"),
    ("😊", "picker.smile"),
    ("😅", "picker.laugh"),
    ("🥰", "picker.love"),
    ("😍", "picker.love"),
    ("😎", "picker.cool"),
    ("🤔", "picker.think"),
    ("😢", "picker.sad"),
    ("😴", "picker.sleep"),
    ("😮", "picker.surprise"),
    ("😡", "picker.angry"),
    ("👋", "picker.hello"),
    ("👍", "picker.approve"),
    ("👎", "picker.disapprove"),
    ("👏", "picker.clap"),
    ("🙏", "picker.thanks"),
    ("🤝", "picker.thanks"),
    ("❤️", "picker.love"),
    ("⭐", "picker.star"),
    ("🔥", "picker.fire"),
    ("✨", "picker.star"),
    ("🎉", "picker.party"),
    ("🎂", "picker.party"),
    ("🐱", "picker.cat"),
    ("🐶", "picker.dog"),
    ("🦈", "picker.shark"),
    ("🌸", "picker.flower"),
    ("☕", "picker.coffee"),
    ("🍕", "picker.pizza"),
    ("✅", "picker.approve"),
    ("❌", "picker.disapprove"),
];

struct Sticker {
    file: &'static str,
    label: &'static str,
    bytes: &'static [u8],
    image: OnceLock<Option<std::sync::Arc<RenderImage>>>,
}

static STICKERS: [Sticker; 4] = [
    Sticker {
        file: "hello.png",
        label: "picker.hello",
        bytes: include_bytes!("../../assets/stickers/hello.png"),
        image: OnceLock::new(),
    },
    Sticker {
        file: "love.png",
        label: "picker.love",
        bytes: include_bytes!("../../assets/stickers/love.png"),
        image: OnceLock::new(),
    },
    Sticker {
        file: "thanks.png",
        label: "picker.thanks",
        bytes: include_bytes!("../../assets/stickers/thanks.png"),
        image: OnceLock::new(),
    },
    Sticker {
        file: "sleep.png",
        label: "picker.sleep",
        bytes: include_bytes!("../../assets/stickers/sleep.png"),
        image: OnceLock::new(),
    },
];

pub(super) struct Picker {
    surface: Surface,
    channel: String,
    anchor: Point<Pixels>,
    query: Entity<InputState>,
    stickers: bool,
    motion: Motion,
}

impl Workspace {
    pub(super) fn open_chat_picker(
        &mut self,
        surface: Surface,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(channel) = self.channel_id_on_surface(surface).map(str::to_owned) else {
            return;
        };
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(tr("picker.search")));
        cx.observe(&query, |_, _, cx| cx.notify()).detach();
        query.update(cx, |input, cx| input.focus(window, cx));
        self.chat_picker = Some(Picker {
            surface,
            channel,
            anchor,
            query,
            stickers: false,
            motion: Style::get(Kind::Popover, cx).motion(cx),
        });
        cx.notify();
    }

    fn close_chat_picker(
        &mut self,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.chat_picker.as_mut() else {
            return;
        };
        if picker.motion.closing() {
            return;
        }
        let query_id = picker.query.entity_id();
        let surface = picker.surface;
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        if let Some(duration) = picker.motion.close(animated) {
            let timer = cx.background_executor().timer(duration);
            cx.spawn(async move |view, cx| {
                timer.await;
                let _ = view.update(cx, |view, cx| {
                    if view
                        .chat_picker
                        .as_ref()
                        .is_some_and(|picker| picker.query.entity_id() == query_id)
                    {
                        view.chat_picker = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.chat_picker = None;
        }
        if restore_focus && self.channel_id_on_surface(surface).is_some() {
            self.composer_input(surface)
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn chat_picker_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let picker = self.chat_picker.as_ref()?;
        if self.channel_id_on_surface(picker.surface) != Some(picker.channel.as_str())
            || self.modal.is_some()
        {
            return None;
        }
        let query = picker.query.read(cx).value().trim().to_lowercase();
        let stickers = picker.stickers;
        let size = window.viewport_size();
        let width = px(320.).min((size.width - px(16.)).max(px(1.)));
        let height = px(260.).min((size.height - px(16.)).max(px(1.)));
        let style = Style::get(Kind::Popover, cx);
        let progress = picker.motion.frame(window, cx.entity_id());
        let closing = picker.motion.closing();
        let surface = picker.surface;
        let channel = picker.channel.clone();
        let matches = |label: &'static str, value: &str| {
            tr(label).to_lowercase().contains(&query) || value.contains(&query)
        };
        let mut items = Vec::new();
        if stickers {
            for sticker in STICKERS
                .iter()
                .filter(|item| matches(item.label, item.file))
            {
                let channel = channel.clone();
                // Built-in, small PNGs. Decode only once per process.
                let picture = sticker
                    .image
                    .get_or_init(|| crate::server_icons::decode_attachment_ref(sticker.bytes));
                items.push(
                    Button::new(sticker.file)
                        .ghost()
                        .size(px(56.))
                        .tooltip(tr(sticker.label))
                        .children(picture.clone().map(|image| img(image).size(px(44.))))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if view.stage_chat_sticker(
                                surface,
                                &channel,
                                sticker.file,
                                sticker.bytes,
                                cx,
                            ) {
                                view.close_chat_picker(true, window, cx);
                            }
                        }))
                        .into_any_element(),
                );
            }
        } else {
            for &(emoji, label) in EMOJI.iter().filter(|(emoji, label)| matches(label, emoji)) {
                let channel = channel.clone();
                items.push(
                    Button::new(emoji)
                        .ghost()
                        .size(px(36.))
                        .child(div().text_size(px(20.)).child(emoji))
                        .tooltip(tr(label))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if view.channel_id_on_surface(surface) != Some(channel.as_str()) {
                                return;
                            }
                            view.composer_input(surface).update(cx, |input, cx| {
                                input.replace(emoji, window, cx);
                            });
                            view.close_chat_picker(true, window, cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        let empty = items.is_empty();
        Some(
            gpui::deferred(
                style
                    .shell("chat-picker")
                    .absolute()
                    .paint_transition(popup_scale(progress), progress)
                    .left(
                        (picker.anchor.x - width)
                            .clamp(px(8.), (size.width - width - px(8.)).max(px(8.))),
                    )
                    .top(
                        (picker.anchor.y - height - px(12.))
                            .clamp(px(8.), (size.height - height - px(8.)).max(px(8.))),
                    )
                    .w(width)
                    .h(height)
                    .p(style.padding)
                    .gap_2()
                    .on_mouse_down_out(cx.listener(|view, _: &gpui::MouseDownEvent, window, cx| {
                        view.close_chat_picker(false, window, cx);
                    }))
                    .on_key_down(cx.listener(
                        move |view, event: &gpui::KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                view.close_chat_picker(true, window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(div().flex().gap_2().children(
                        [(false, "picker.emoji"), (true, "picker.stickers")].map(|(tab, label)| {
                            Button::new(label)
                                .ghost()
                                .label(tr(label))
                                .selected(tab == stickers)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(picker) = view.chat_picker.as_mut() {
                                        picker.stickers = tab;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ))
                    .child(Input::new(&picker.query))
                    .child(
                        div()
                            .id("chat-picker-items")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .when(empty, |body| {
                                body.child(div().text_sm().child(tr("picker.empty")))
                            })
                            .child(div().flex().flex_wrap().gap_1().children(items)),
                    )
                    .when(closing, |body| {
                        body.child(div().absolute().inset_0().occlude())
                    }),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}
