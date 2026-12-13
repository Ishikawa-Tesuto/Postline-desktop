//! Workspace coordinates popup lifetimes; individual features only build actions.
use super::{motion::Motion, Workspace};
use crate::appearance::AppearancePreferences;
use crate::ui::{
    menu::{Item, Menu as PopupMenu},
    popup::{Kind, Style},
};
use gpui::{
    deferred, div, prelude::*, AnyElement, App, Context, DismissEvent, Entity, FocusHandle,
    Focusable, Pixels, Point, Subscription, Window,
};
#[derive(Clone, PartialEq, Eq)]
pub(super) enum MenuKind {
    Message(u64),
    Composer(String),
    Image(String),
    Server(String),
    Member(String),
    ChannelList(String),
    ChannelListBackground,
    DirectMessage(String),
    ChatTab(usize),
    VoiceDevices { input: bool },
    VoiceParticipant(String),
}

#[derive(PartialEq, Eq)]
pub(super) enum PopupTrigger {
    Context(MenuKind),
    ChatPicker(super::media_player::Surface, Option<u64>, bool),
    Profile(bool),
}

pub(super) struct OutsidePress {
    trigger: PopupTrigger,
    position: Point<Pixels>,
    when: std::time::Instant,
}

impl OutsidePress {
    fn matches(&self, trigger: &PopupTrigger, position: Point<Pixels>) -> bool {
        &self.trigger == trigger
            && self.when.elapsed() < std::time::Duration::from_secs(1)
            && (self.position.x - position.x).abs() <= gpui::px(8.)
            && (self.position.y - position.y).abs() <= gpui::px(8.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    #[test]
    fn outside_press_cancels_only_the_matching_popup_activation() {
        let trigger = || PopupTrigger::Context(MenuKind::VoiceDevices { input: true });
        let position = point(px(100.), px(40.));
        let press = OutsidePress { trigger: trigger(), position, when: std::time::Instant::now() };
        assert!(press.matches(&trigger(), position));
        assert!(!press.matches(&trigger(), point(px(100.), px(58.))));
        assert!(!press.matches(&PopupTrigger::Context(MenuKind::VoiceDevices { input: false }), position));
    }
}

pub(super) struct ContextMenu {
    pub(super) kind: MenuKind,
    position: Point<Pixels>,
    popup: Entity<PopupMenu>,
    motion: Motion,
    restore_focus: Option<FocusHandle>,
    _dismiss: Subscription,
}

impl ContextMenu {
    pub(super) fn is_server(&self) -> bool {
        matches!(&self.kind, MenuKind::Server(_))
    }
    pub(super) fn is_server_for(&self, id: &str) -> bool {
        matches!(&self.kind, MenuKind::Server(current) if current == id)
    }
    pub(super) fn is_channel_list(&self, id: &str) -> bool {
        matches!(&self.kind, MenuKind::ChannelList(current) if current.as_str() == id)
    }
    pub(super) fn closing(&self) -> bool {
        self.motion.closing()
    }

    fn restore_focus(&mut self, window: &mut Window, cx: &App) {
        if self.popup.focus_handle(cx).contains_focused(window, cx)
            || self.popup.focus_handle(cx).is_focused(window)
        {
            match self.restore_focus.take() {
                Some(focus) => focus.focus(window),
                None => window.blur(),
            }
        }
    }
}

impl Workspace {
    pub(super) fn note_popup_outside_press(&mut self, trigger: PopupTrigger, position: Point<Pixels>) {
        self.popup_outside_press = Some(OutsidePress { trigger, position, when: std::time::Instant::now() });
    }

    pub(super) fn popup_closed_on_press(&mut self, trigger: PopupTrigger, position: Point<Pixels>) -> bool {
        self.popup_outside_press.take().is_some_and(|press| press.matches(&trigger, position))
    }
    pub(super) fn profile_context_item(
        &self,
        target: super::profiles::ProfileTarget,
        cx: &Context<Self>,
    ) -> Item {
        let weak = cx.weak_entity();
        let account = self.account_revision;
        let server = self.server_revision;
        let channel = self.channel_revision;
        Item::new(crate::locale::tr("common.profile")).symbol(crate::server_icons::PEOPLE).on_click(move |_, window, cx| {
            let weak = weak.clone();
            let target = target.clone();
            window.defer(cx, move |window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    if view.account_revision != account || view.server_revision != server
                        || view.channel_revision != channel || view.modal.is_some()
                    {
                        return;
                    }
                    view.dismiss_context_menu_now(window, cx);
                    view.show_profile(target, window, cx);
                });
            });
        })
    }

    pub(super) fn copy_user_id_context_item(id: String) -> Item {
        Item::new(crate::locale::tr("account_popup.copy_user_id")).symbol(crate::server_icons::ID)
            .on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(id.clone())))
    }

    pub(super) fn show_context_menu(
        &mut self,
        kind: MenuKind,
        popup: Entity<PopupMenu>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.popup_closed_on_press(PopupTrigger::Context(kind.clone()), position) {
            return;
        }
        if self.context_menu.as_ref().is_some_and(|menu| menu.kind == kind && !menu.closing()) {
            self.close_context_menu(window, cx);
            return;
        }
        self.dismiss_context_menu_now(window, cx);
        self.dismiss_account_popup_now(window, cx);
        self.dismiss_folder_popup_now(window, cx);
        self.presence_menu_open = false;
        self.dismiss_mini_profile_now(window, cx);
        let restore_focus = window.focused(cx);
        popup.focus_handle(cx).focus(window);
        let view = cx.entity().downgrade();
        let dismiss_kind = kind.clone();
        let dismiss = window.subscribe(&popup, cx, move |popup, _: &DismissEvent, window, cx| {
            let _ = view.update(cx, |view, cx| {
                if view
                    .context_menu
                    .as_ref()
                    .is_some_and(|menu| menu.popup == popup)
                {
                    if let Some(position) = popup.read(cx).outside_press() {
                        view.note_popup_outside_press(PopupTrigger::Context(dismiss_kind.clone()), position);
                    }
                    view.close_context_menu(window, cx);
                }
            });
        });
        self.context_menu = Some(ContextMenu {
            kind,
            position,
            popup,
            motion: Style::get(Kind::Menu, cx).motion(cx),
            restore_focus,
            _dismiss: dismiss,
        });
        cx.notify();
    }

    pub(super) fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        if menu.motion.closing() {
            return;
        }
        let animated = cx.global::<AppearancePreferences>().options.animate_modals;
        let Some(duration) = menu.motion.close(animated) else {
            self.dismiss_context_menu_now(window, cx);
            return;
        };
        menu.restore_focus(window, cx);
        let popup_id = menu.popup.entity_id();
        let timer = cx.background_executor().timer(duration);
        cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view
                    .context_menu
                    .as_ref()
                    .is_some_and(|menu| menu.popup.entity_id() == popup_id)
                {
                    view.dismiss_context_menu_now(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn dismiss_context_menu_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut menu) = self.context_menu.take() {
            menu.restore_focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn context_menu_layer(
        &self,
        window: &Window,
        surface: gpui::EntityId,
        cx: &App,
    ) -> Option<AnyElement> {
        let menu = self.context_menu.as_ref()?;
        let progress = menu.motion.frame(window, surface);
        let style = Style::get(Kind::Menu, cx);
        Some(
            deferred(
                style.place(
                    div()
                        .relative()
                        .occlude()
                        .paint_transition(crate::ui::motion::popup_scale(progress), progress)
                        .child(menu.popup.clone())
                        .when(menu.motion.closing(), |body| {
                            body.child(div().absolute().inset_0().occlude())
                        }),
                    menu.position,
                    gpui::Corner::TopLeft,
                    progress,
                ),
            )
            .with_priority(if self.image_viewer.is_some() {
                6
            } else if matches!(menu.kind, MenuKind::VoiceDevices { .. }) {
                3
            } else {
                1
            })
            .into_any_element(),
        )
    }
}
