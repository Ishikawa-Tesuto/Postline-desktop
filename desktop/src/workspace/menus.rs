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
    VoiceDevices,
    VoiceParticipant,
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
    pub(super) fn profile_context_item(
        &self,
        target: super::profiles::ProfileTarget,
        cx: &Context<Self>,
    ) -> Item {
        let weak = cx.weak_entity();
        let account = self.account_revision;
        let server = self.server_revision;
        let channel = self.channel_revision;
        Item::new(crate::locale::tr("common.profile")).on_click(move |_, window, cx| {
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
        Item::new(crate::locale::tr("account_popup.copy_user_id"))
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
        self.dismiss_context_menu_now(window, cx);
        self.dismiss_account_popup_now(window, cx);
        self.dismiss_folder_popup_now(window, cx);
        self.presence_menu_open = false;
        self.dismiss_mini_profile_now(window, cx);
        let restore_focus = window.focused(cx);
        popup.focus_handle(cx).focus(window);
        let view = cx.entity().downgrade();
        let dismiss = window.subscribe(&popup, cx, move |popup, _: &DismissEvent, window, cx| {
            let _ = view.update(cx, |view, cx| {
                if view
                    .context_menu
                    .as_ref()
                    .is_some_and(|menu| menu.popup == popup)
                {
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
            } else if menu.kind == MenuKind::VoiceDevices {
                3
            } else {
                1
            })
            .into_any_element(),
        )
    }
}
