use std::{collections::HashMap, sync::Arc, time::Instant};

use gpui::prelude::*;
use gpui::{App, Context, WeakEntity, div, px};
use gpui_component::{Disableable, Selectable, Theme, button::ButtonVariants};
use postline_core::{Message, MessageReaction, ReactionChange};
use tokio::sync::Semaphore;

use super::{Workspace, history::HistoryView, media_player::Surface};
use crate::{locale::tr, ui::controls::Button};

const CACHE_SIZE: usize = 1024;

#[derive(Default)]
struct Entry {
    channel: String,
    items: Vec<MessageReaction>,
    loaded: bool,
    dirty: bool,
    reading: bool,
    writing: bool,
    requested: Option<Instant>,
}

pub(super) struct Reactions {
    entries: HashMap<u64, Entry>,
    reads: Arc<Semaphore>,
}

impl Default for Reactions {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            reads: Arc::new(Semaphore::new(6)),
        }
    }
}

impl Reactions {
    fn entry(&mut self, channel: &str, id: u64) -> &mut Entry {
        if self.entries.len() >= CACHE_SIZE && !self.entries.contains_key(&id) {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| !entry.reading && !entry.writing)
                .min_by_key(|(_, entry)| entry.requested)
                .map(|(id, _)| *id);
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.entry(id).or_insert_with(|| Entry {
            channel: channel.to_owned(),
            dirty: true,
            ..Default::default()
        })
    }

    pub(super) fn needs_read(&self, id: u64) -> bool {
        self.entries
            .get(&id)
            .is_none_or(|entry| entry.dirty && !entry.reading && !entry.writing)
    }

    pub(super) fn invalidate_channel(&mut self, channel: &str) {
        for entry in self
            .entries
            .values_mut()
            .filter(|entry| entry.channel == channel)
        {
            entry.dirty = true;
        }
    }

    pub(super) fn remove(&mut self, id: u64) {
        self.entries.remove(&id);
    }

    pub(super) fn row(
        &self,
        message: &Message,
        surface: Surface,
        live: bool,
        view: WeakEntity<Workspace>,
        cx: &App,
    ) -> Option<gpui::Div> {
        let entry = self.entries.get(&message.id)?;
        if entry.items.is_empty() {
            return None;
        }
        let colors = Theme::global(cx).colors;
        let id = message.id;
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .min_w(px(0.))
                .pt_1()
                .children(entry.items.iter().map(|reaction| {
                    let emoji = reaction.emoji.clone();
                    let view = view.clone();
                    Button::new(gpui::SharedString::from(format!("reaction-{id}-{emoji}")))
                        .compact()
                        .h(px(28.))
                        .px(px(7.))
                        .selected(reaction.has_me)
                        .disabled(!live || entry.writing)
                        .tooltip(tr(if reaction.has_me {
                            "messages.remove_reaction"
                        } else {
                            "messages.add_reaction"
                        }))
                        .border_1()
                        .border_color(if reaction.has_me {
                            colors.primary
                        } else {
                            colors.border
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_xs()
                                .child(div().text_size(px(13.)).child(super::chat_picker::emoji_text(&emoji)))
                                .child(reaction.count.to_string()),
                        )
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = view.update(cx, |view, cx| {
                                view.toggle_message_reaction(surface, id, &emoji, cx);
                            });
                        })
                })),
        )
    }
}

impl Workspace {
    fn refresh_reaction_rows(&self, message: u64) {
        for surface in [HistoryView::Main, HistoryView::VoiceChat] {
            let history = self.history(surface);
            if let Ok(index) = history
                .timeline
                .items()
                .binary_search_by_key(&message, |item| item.id)
            {
                history.refresh_row(index);
            }
        }
    }

    pub(super) fn receive_reaction_change(
        &mut self,
        change: ReactionChange,
        cx: &mut Context<Self>,
    ) {
        // The gateway can repeat an idempotent add/remove. Refresh totals from
        // the server so duplicate events never increment or decrement twice.
        if let Some(entry) = self.reactions.entries.get_mut(&change.message_id) {
            entry.dirty = true;
            self.read_message_reactions(&change.channel_id, change.message_id, cx);
        }
    }

    pub(super) fn read_message_reactions(
        &mut self,
        channel: &str,
        id: u64,
        cx: &mut Context<Self>,
    ) {
        if !self.reactions.needs_read(id) {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let entry = self.reactions.entry(channel, id);
        entry.reading = true;
        entry.dirty = false;
        entry.requested = Some(Instant::now());
        let reads = Arc::clone(&self.reactions.reads);
        let api = self.api.clone();
        let account = self.account_revision;
        let channel = channel.to_owned();
        let request_channel = channel.clone();
        let task = self.runtime.spawn(async move {
            let _permit = reads.acquire().await?;
            api.message_reactions(&session, &request_channel, id).await
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if account != view.account_revision {
                    return;
                }
                let Some(entry) = view.reactions.entries.get_mut(&id) else {
                    return;
                };
                entry.reading = false;
                let changed = if entry.dirty || entry.writing {
                    false
                } else if let Ok(Ok(mut items)) = result {
                    items.retain(|item| item.count > 0);
                    items.sort_unstable_by(|a, b| a.emoji.cmp(&b.emoji));
                    entry.loaded = true;
                    let changed = entry.items != items;
                    entry.items = items;
                    changed
                } else {
                    false
                };
                if changed {
                    view.refresh_reaction_rows(id);
                    cx.notify();
                }
                if view.reactions.needs_read(id) {
                    view.read_message_reactions(&channel, id, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn toggle_message_reaction(
        &mut self,
        surface: Surface,
        id: u64,
        emoji: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(message) = self.message_on_surface(id, surface) else {
            return false;
        };
        if !self.chat_live(surface)
            || message.is_system_membership()
            || self.channel_id_on_surface(surface) != Some(message.channel_id.as_str())
        {
            return false;
        }
        let Some(session) = self.session.clone() else {
            return false;
        };
        let channel = message.channel_id.clone();
        let entry = self.reactions.entry(&channel, id);
        if entry.writing {
            return false;
        }
        let has_me = (entry.loaded && !entry.dirty).then(|| {
            entry
                .items
                .iter()
                .any(|item| item.emoji == emoji && item.has_me)
        });
        entry.writing = true;
        entry.dirty = true;
        self.refresh_reaction_rows(id);
        cx.notify();
        let api = self.api.clone();
        let account = self.account_revision;
        let emoji = emoji.to_owned();
        let request_channel = channel.clone();
        let task = self.runtime.spawn(async move {
            let active = match has_me {
                Some(active) => active,
                None => api
                    .message_reactions(&session, &request_channel, id)
                    .await?
                    .iter()
                    .any(|item| item.emoji == emoji && item.has_me),
            };
            api.set_message_reaction(&session, &request_channel, id, &emoji, !active)
                .await?;
            Ok::<_, anyhow::Error>((!active).then_some(emoji))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if account != view.account_revision {
                    return;
                }
                let Some(entry) = view.reactions.entries.get_mut(&id) else {
                    return;
                };
                entry.writing = false;
                if let Ok(Ok(Some(emoji))) = &result {
                    view.record_emoji_use(emoji, cx);
                }
                if !matches!(result, Ok(Ok(_)))
                    && view.channel_id_on_surface(surface) == Some(channel.as_str())
                {
                    let text = tr("messages.reaction_failed").to_owned();
                    match surface {
                        Surface::History => view.notice = Some(text),
                        Surface::VoiceChat => view.voice_chat.error = Some(text),
                        Surface::Inbox => {}
                    }
                }
                view.refresh_reaction_rows(id);
                view.read_message_reactions(&channel, id, cx);
                cx.notify();
            });
        })
        .detach();
        true
    }
}
