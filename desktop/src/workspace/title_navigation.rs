//! Window navigation history. Only explicit navigation records a visit;
//! background channel/layout refreshes must not overwrite the forward stack.
use gpui::{Context, Window};

use super::Workspace;

const LIMIT: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Destination {
    Home,
    Server { id: String, channel: Option<String> },
    Dm(String),
}

#[derive(Default)]
pub(super) struct TitleHistory {
    back: Vec<Destination>,
    forward: Vec<Destination>,
    replaying: bool,
}

fn push(stack: &mut Vec<Destination>, destination: Destination) {
    if stack.last() == Some(&destination) { return; }
    if stack.len() >= LIMIT { stack.remove(0); }
    stack.push(destination);
}

impl TitleHistory {
    pub(super) fn can_step(&self, forward: bool) -> bool {
        if forward { !self.forward.is_empty() } else { !self.back.is_empty() }
    }

    fn visit(&mut self, current: Destination, next: &Destination) {
        if !self.replaying && &current != next {
            push(&mut self.back, current);
            self.forward.clear();
        }
    }

    fn pop(&mut self, forward: bool) -> Option<Destination> {
        if forward { self.forward.pop() } else { self.back.pop() }
    }

    fn remember_opposite(&mut self, forward: bool, current: Destination) {
        push(if forward { &mut self.back } else { &mut self.forward }, current);
    }
}

impl Workspace {
    pub(super) fn title_destination(&self) -> Destination {
        if let Some(server) = &self.server {
            Destination::Server { id: server.id.clone(), channel: self.channel.as_ref().map(|ch| ch.id.clone()) }
        } else if let Some(channel) = &self.channel {
            Destination::Dm(channel.id.clone())
        } else {
            Destination::Home
        }
    }

    pub(super) fn record_title_navigation(&mut self, next: Destination) {
        if self.session.is_none() { return; }
        let current = self.title_destination();
        if current != next && !self.title_history.replaying { self.leave_pinned_chat_tab(); }
        self.title_history.visit(current, &next);
    }

    pub(super) fn record_channel_navigation(&mut self, channel: &postline_core::Channel) {
        let Some(server) = &self.server else { return; };
        if channel.is_rules() { return; } // Rules are a modal, not a workspace destination.
        let id = if channel.is_voice() {
            let Some(linked) = channel.linked_text_channel_id.clone() else { return; };
            linked
        } else { channel.id.clone() };
        self.record_title_navigation(Destination::Server { id: server.id.clone(), channel: Some(id) });
    }

    pub(super) fn open_title_destination(
        &mut self, next: Destination, window: &mut Window, cx: &mut Context<Self>,
    ) -> bool {
        match next {
            Destination::Home => {
                self.show_home(window, cx);
                true
            }
            Destination::Dm(id) => {
                if let Some(dm) = self.home.find_dm(&id) {
                    self.select_dm_restored(dm, window, cx);
                    true
                } else { false }
            }
            Destination::Server { id, channel } => {
                if self.server.as_ref().is_some_and(|s| s.id == id) {
                    if channel.is_none() { return true; }
                    // The stored channel is a text channel, including the
                    // linked text channel of a Voice Stage. Never join voice
                    // merely because the user pressed Back or Forward.
                    if let Some(ch) = channel.as_ref().and_then(|id| self.channels.iter()
                        .find(|ch| &ch.id == id && !ch.is_voice() && !ch.is_rules()).cloned()) {
                        self.pending_message_jump = None;
                        self.exact_server_channel = Some(ch.id.clone());
                        self.select_channel(ch, window, cx);
                        true
                    } else { false }
                } else if let Some(server) = self.servers.iter().find(|s| s.id == id).cloned() {
                    self.pending_message_jump = None;
                    self.select_server_preferring(server, channel.clone(), window, cx);
                    self.exact_server_channel = channel;
                    true
                } else { false }
            }
        }
    }

    pub(super) fn open_tab_destination(
        &mut self, target: Destination, window: &mut Window, cx: &mut Context<Self>,
    ) -> bool {
        let current = self.title_destination();
        self.title_history.replaying = true;
        let opened = self.open_title_destination(target.clone(), window, cx);
        self.title_history.replaying = false;
        if opened { self.title_history.visit(current, &target); }
        opened
    }

    pub(super) fn step_title_history(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() || self.modal.is_some() || self.layout_editor.editing() { return; }
        let current = self.title_destination();
        while let Some(next) = self.title_history.pop(forward) {
            if next == current { continue; }
            // Resolve IDs against the current account's data, never snapshots
            // of messages or credentials. Re-enter through normal access checks.
            self.leave_pinned_chat_tab();
            self.title_history.replaying = true;
            let opened = self.open_title_destination(next, window, cx);
            self.title_history.replaying = false;
            if opened {
                self.title_history.remember_opposite(forward, current);
                break;
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dm(id: &str) -> Destination { Destination::Dm(id.to_owned()) }

    #[test]
    fn navigation_branches_clear_forward() {
        let mut history = TitleHistory::default();
        history.visit(dm("a"), &dm("b"));
        history.visit(dm("b"), &dm("c"));
        assert_eq!(history.pop(false), Some(dm("b")));
        history.remember_opposite(false, dm("c"));
        assert!(history.can_step(true));
        history.visit(dm("b"), &dm("d"));
        assert!(!history.can_step(true));
        assert_eq!(history.pop(false), Some(dm("b")));
        assert_eq!(history.pop(false), Some(dm("a")));
    }

    #[test]
    fn same_destination_and_replay_do_not_record() {
        let mut history = TitleHistory::default();
        history.visit(dm("a"), &dm("a"));
        history.replaying = true;
        history.visit(dm("a"), &dm("b"));
        assert!(!history.can_step(false));
    }

    #[test]
    fn history_is_bounded() {
        let mut history = TitleHistory::default();
        for i in 0..(LIMIT + 5) {
            history.visit(dm(&i.to_string()), &dm("next"));
        }
        assert_eq!(history.back.len(), LIMIT);
        assert_eq!(history.back.first(), Some(&dm("5")));
    }
}
