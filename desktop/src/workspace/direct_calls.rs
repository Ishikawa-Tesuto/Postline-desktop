use std::collections::VecDeque;
use std::time::Duration;

use gpui::{div, prelude::*, px, Context, Window};
use gpui_component::{button::ButtonVariants, Disableable};
use postline_core::{DirectCall, DirectCallPhase};

use super::Workspace;
use crate::{
    locale::tr,
    ui::{
        controls::Button,
        popup::{Kind, Style},
    },
};

#[derive(Default)]
pub(super) struct State {
    call: Option<DirectCall>,
    // Only the device which placed or accepted the call connects automatically.
    requested: Option<String>,
    connected_call: Option<String>,
    pending: bool,
    revision: u64,
    ended: VecDeque<String>,
}

impl Workspace {
    pub(super) fn direct_call_shows_video(&self, channel: &str) -> bool {
        self.direct_calls.call.as_ref().is_some_and(|call| {
            call.channel_id == channel && self.direct_calls.connected_call.as_deref() == Some(call.id.as_str())
        })
    }

    pub(super) fn can_start_direct_call(&self) -> bool {
        self.server.is_none() && self.conversation_profile_target().is_some()
    }

    pub(super) fn call_button_disabled(&self) -> bool {
        self.direct_calls.pending || self.direct_calls.call.is_some()
    }

    pub(super) fn start_direct_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.call_button_disabled() || !self.can_start_direct_call() {
            return;
        }
        let Some(channel) = self.channel.as_ref().map(|channel| channel.id.clone()) else {
            return;
        };
        let Some(session) = self.session.clone() else {
            return;
        };
        let api = self.api.clone();
        let account = self.account_revision;
        self.direct_calls.pending = true;
        self.notice = None;
        let request = self
            .runtime
            .spawn(async move { api.start_direct_call(&session, &channel).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != account {
                    return;
                }
                view.direct_calls.pending = false;
                match result {
                    Ok(Ok(call)) if !view.direct_calls.ended.contains(&call.id) => {
                        view.direct_calls.requested = Some(call.id.clone());
                        view.receive_direct_call(call, window, cx);
                        view.refresh_direct_call(window, cx);
                    }
                    Ok(Ok(_)) => {}
                    Ok(Err(error))
                        if postline_core::auth_error_code(&error) == Some("direct_call_busy") =>
                    {
                        view.notice = Some(tr("calls.busy").into());
                    }
                    _ => view.notice = Some(tr("calls.unavailable").into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn accept_direct_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.direct_calls.pending {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let Some(call) = self.direct_calls.call.as_ref().filter(|call| {
            call.phase == DirectCallPhase::Ringing && call.recipient_id == session.user.id
        }) else {
            return;
        };
        let id = call.id.clone();
        self.direct_calls.pending = true;
        // Set consent only after the POST succeeds on this device.
        let api = self.api.clone();
        let account = self.account_revision;
        let request = self
            .runtime
            .spawn(async move { api.accept_direct_call(&session, &id).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != account {
                    return;
                }
                view.direct_calls.pending = false;
                match result {
                    Ok(Ok(call)) if !view.direct_calls.ended.contains(&call.id) => {
                        view.direct_calls.requested = Some(call.id.clone());
                        view.receive_direct_call(call, window, cx);
                    }
                    Ok(Ok(_)) => {}
                    _ => {
                        view.notice = Some(tr("calls.unavailable").into());
                        view.refresh_direct_call(window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn receive_direct_call(
        &mut self,
        call: DirectCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(user) = self
            .session
            .as_ref()
            .map(|session| session.user.id.as_str())
        else {
            return;
        };
        let outgoing = call.caller_id == user;
        if !outgoing && call.recipient_id != user {
            return;
        }
        if call.phase == DirectCallPhase::Ended {
            self.forget_direct_call(&call.id, cx);
            return;
        }
        if self.direct_calls.ended.contains(&call.id) {
            return;
        }
        let current = self
            .direct_calls
            .call
            .as_ref()
            .filter(|current| current.id == call.id);
        if matches!(current.map(|c| c.phase), Some(DirectCallPhase::Active))
            && call.phase == DirectCallPhase::Ringing
        {
            return;
        }
        let start_ringing = call.phase == DirectCallPhase::Ringing && current.is_none();
        let stop_ringing = call.phase == DirectCallPhase::Active
            && current.is_some_and(|current| current.phase == DirectCallPhase::Ringing);
        let join = call.phase == DirectCallPhase::Active
            && self.direct_calls.requested.as_deref() == Some(call.id.as_str())
            && self.direct_calls.connected_call.as_deref() != Some(call.id.as_str());
        let name = if outgoing {
            call.recipient_name.clone()
        } else {
            call.caller_name.clone()
        };
        self.direct_calls.call = Some(call.clone());
        self.direct_calls.revision = self.direct_calls.revision.wrapping_add(1);

        if stop_ringing {
            self.stop_direct_ring();
        }
        if start_ringing {
            self.ring_for_call(&call, outgoing, cx);
        }
        if join {
            self.direct_calls.connected_call = Some(call.id.clone());
            self.connect_direct_voice(call.id, name, window, cx);
        }
        cx.notify();
    }

    fn ring_for_call(&mut self, call: &DirectCall, outgoing: bool, cx: &mut Context<Self>) {
        let delay = call
            .expires_at
            .saturating_sub(chrono::Utc::now().timestamp_millis())
            .clamp(0, 45_000);
        if delay > 0 {
            self.play_direct_ring(outgoing);
        }
        let id = call.id.clone();
        let account = self.account_revision;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            executor.timer(Duration::from_millis(delay as u64)).await;
            let _ =
                view.update(cx, |view, cx| {
                    if view.account_revision == account
                        && view.direct_calls.call.as_ref().is_some_and(|call| {
                            call.id == id && call.phase == DirectCallPhase::Ringing
                        })
                    {
                        view.forget_direct_call(&id, cx);
                    }
                });
        })
        .detach();
    }

    pub(super) fn refresh_direct_call(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let account = self.account_revision;
        let revision = self.direct_calls.revision;
        let api = self.api.clone();
        let request = self
            .runtime
            .spawn(async move { api.direct_call(&session).await });
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(result)) = request.await else {
                return;
            };
            let _ = view.update_in(cx, |view, window, cx| {
                if view.account_revision != account || view.direct_calls.revision != revision {
                    return;
                }
                if let Some(call) = result {
                    view.receive_direct_call(call, window, cx);
                } else if let Some(id) = view.direct_calls.call.as_ref().map(|call| call.id.clone())
                {
                    view.forget_direct_call(&id, cx);
                }
            });
        })
        .detach();
    }

    fn forget_direct_call(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.direct_calls.ended.iter().any(|old| old == id) {
            if self.direct_calls.ended.len() == 16 {
                self.direct_calls.ended.pop_front();
            }
            self.direct_calls.ended.push_back(id.to_owned());
        }
        self.direct_calls.revision = self.direct_calls.revision.wrapping_add(1);
        if self.direct_calls.requested.as_deref() == Some(id) {
            self.direct_calls.requested = None;
        }
        if self
            .direct_calls
            .call
            .as_ref()
            .is_some_and(|call| call.id == id)
        {
            self.direct_calls.call = None;
            self.stop_direct_ring();
        }
        if self.direct_calls.connected_call.as_deref() == Some(id) {
            self.direct_calls.connected_call = None;
            self.leave_voice_transport(cx);
        }
        cx.notify();
    }

    pub(super) fn end_current_direct_call(&mut self, cx: &mut Context<Self>) -> bool {
        // The global voice dock disconnects only its own voice transport.
        let Some(id) = self.direct_calls.connected_call.clone() else {
            return false;
        };
        self.end_direct_call(id, cx);
        true
    }

    fn end_direct_call(&mut self, id: String, cx: &mut Context<Self>) {
        self.forget_direct_call(&id, cx);
        if let Some(session) = self.session.clone() {
            let api = self.api.clone();
            self.runtime.spawn(async move {
                // A transient failure must not leave the remote caller ringing.
                for _ in 0..2 {
                    if api.end_direct_call(&session, &id).await.is_ok() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(350)).await;
                }
            });
        }
    }

    pub(super) fn reset_direct_calls(&mut self, cx: &mut Context<Self>) {
        let id = self
            .direct_calls
            .connected_call
            .clone()
            .or_else(|| self.direct_calls.requested.clone());
        if let Some(id) = id {
            self.end_direct_call(id, cx);
        }
        self.stop_direct_ring();
        self.direct_calls = State::default();
    }

    pub(super) fn direct_call_banner(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let call = self.direct_calls.call.as_ref()?;
        if self.direct_calls.connected_call.as_deref() == Some(&call.id) {
            return None;
        }
        let outgoing = self.session.as_ref()?.user.id == call.caller_id;
        let ringing = call.phase == DirectCallPhase::Ringing;
        let peer = if outgoing {
            &call.recipient_name
        } else {
            &call.caller_name
        };
        let title = if !ringing {
            crate::locale::tf!("calls.active", user = peer)
        } else if outgoing {
            crate::locale::tf!("calls.outgoing", user = peer)
        } else {
            crate::locale::tf!("calls.incoming", user = peer)
        };
        let id = call.id.clone();
        let style = Style::get(Kind::Popover, cx);
        Some(
            style
                .shell("direct-call-banner")
                .absolute()
                .top(px(48.))
                .right_3()
                .w(px(350.))
                .max_w_full()
                .p(style.padding)
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().min_w_0().flex_1().text_sm().truncate().child(title))
                .when(ringing && !outgoing, |row| {
                    row.child(
                        Button::new("accept-direct-call")
                            .primary()
                            .compact()
                            .label(tr("calls.accept"))
                            .disabled(self.direct_calls.pending)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.accept_direct_call(window, cx)
                            })),
                    )
                })
                .child(
                    Button::new("end-direct-call")
                        .ghost()
                        .compact()
                        .disabled(self.direct_calls.pending)
                        .label(tr(if ringing && !outgoing {
                            "calls.decline"
                        } else {
                            "calls.end"
                        }))
                        .on_click(
                            cx.listener(move |view, _, _, cx| view.end_direct_call(id.clone(), cx)),
                        ),
                )
                .into_any_element(),
        )
    }
}
