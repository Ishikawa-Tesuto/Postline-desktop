use crate::locale::tr;
use crate::ui::controls::Button;
use gpui::prelude::*;
use gpui::{div, px, AppContext, Context, Entity, Window};
use gpui_component::{
    button::ButtonVariants,
    input::{Input, InputState},
    scroll::ScrollableElement,
    Disableable, Selectable, Theme,
};
use postline_core::{SearchFilters, SearchHit};

use super::{chat::message_time, modals::ModalContent, Workspace};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchScope {
    Server,
    Channel,
}

pub(super) struct SearchState {
    pub query: Entity<InputState>,
    pub author: Entity<InputState>,
    pub channel_name: Entity<InputState>,
    pub from_date: Entity<InputState>,
    pub to_date: Entity<InputState>,
    pub scope: SearchScope,
    pub selected_author: Option<SelectedAuthor>,
    pub quick_open: bool,
    pub advanced_mode: bool,
    pub exact: bool,
    pub loading: bool,
    pub searched: bool,
    pub error: Option<String>,
    pub results: Vec<SearchHit>,
    pub next: Option<String>,
    pub applied: Option<SearchFilters>,
    pub generation: u64,
}

impl SearchState {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            query: cx
                .new(|cx| InputState::new(window, cx).placeholder(tr("search.search_messages"))),
            author: cx
                .new(|cx| InputState::new(window, cx).placeholder(tr("search.author_username"))),
            channel_name: cx
                .new(|cx| InputState::new(window, cx).placeholder(tr("search.channel_name"))),
            from_date: cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD")),
            to_date: cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD")),
            scope: SearchScope::Server,
            selected_author: None,
            quick_open: false,
            advanced_mode: false,
            exact: false,
            loading: false,
            searched: false,
            error: None,
            results: Vec::new(),
            next: None,
            applied: None,
            generation: 0,
        }
    }
}

#[derive(Clone)]
pub(super) struct SelectedAuthor {
    token: String,
    user_id: String,
}

#[derive(Clone)]
struct AuthorSuggestion {
    user_id: String,
    username: String,
    label: String,
}

// The @ prefix only denotes an author when it resolves to a real user.
// Otherwise the complete input, including @, is an ordinary text query.
fn author_prefix(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim_start().strip_prefix('@')?;
    let boundary = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, remainder) = rest.split_at(boundary);
    Some((name, remainder.trim_start()))
}

impl Workspace {
    fn author_suggestions(&self, prefix: &str, max: usize, exact: bool) -> Vec<AuthorSuggestion> {
        let query = prefix.to_lowercase();
        let mut results = Vec::new();
        let mut add = |id: &str, username: &str, label: &str| {
            if results.len() >= max
                || results
                    .iter()
                    .any(|item: &AuthorSuggestion| item.user_id == id)
            {
                return;
            }
            let uname = username.to_lowercase();
            let title = label.to_lowercase();
            let found = if exact {
                uname == query || title == query
            } else {
                uname.contains(&query) || title.contains(&query)
            };
            if found {
                results.push(AuthorSuggestion {
                    user_id: id.to_owned(),
                    username: username.to_owned(),
                    label: label.to_owned(),
                });
            }
        };
        if let Some(session) = self.session.as_ref() {
            add(
                &session.user.id,
                &session.user.username,
                session.user.label(),
            );
        }
        if self.server.is_some() {
            if let Some(Ok(members)) = &self.server_members {
                for member in members {
                    add(&member.user_id, &member.username, member.label());
                }
            }
        } else if let Some(channel) = self.channel.as_ref() {
            if let Some(dm) = self.home.find_dm(&channel.id) {
                for recipient in &dm.recipients {
                    add(&recipient.id, &recipient.username, recipient.label());
                }
            }
        }
        results
    }

    fn apply_author_suggestion(
        &mut self,
        author: AuthorSuggestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.search.query.read(cx).value().to_string();
        let remainder = author_prefix(&current)
            .map(|(_, rest)| rest)
            .unwrap_or(current.trim());
        let token = format!("@{}", author.username);
        let updated = if remainder.is_empty() {
            format!("{token} ")
        } else {
            format!("{token} {remainder}")
        };
        self.search.selected_author = Some(SelectedAuthor {
            token,
            user_id: author.user_id,
        });
        self.search.query.update(cx, |input, cx| {
            input.set_value(updated, window, cx);
            input.focus(window, cx);
        });
        self.search.quick_open = true;
        cx.notify();
    }

    fn begin_author_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.search.query.read(cx).value().trim().to_string();
        let query = if current.starts_with('@') {
            current
        } else if current.is_empty() {
            "@".to_string()
        } else {
            format!("@ {current}")
        };
        self.search.quick_open = true;
        self.search.selected_author = None;
        self.search.query.update(cx, |input, cx| {
            input.set_value(query, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn search_context(&self) -> Option<SearchScope> {
        if self.server.is_some() {
            Some(SearchScope::Server)
        } else if self.channel.is_some() {
            Some(SearchScope::Channel)
        } else {
            None
        }
    }

    pub(super) fn search_query_changed(&mut self, cx: &mut Context<Self>) {
        let current = self.search.query.read(cx).value().to_string();
        if self
            .search
            .selected_author
            .as_ref()
            .is_some_and(|selected| !current.starts_with(&format!("{} ", selected.token)))
        {
            self.search.selected_author = None;
        }
        self.search.generation += 1;
        self.search.loading = false;
        self.search.searched = false;
        self.search.results.clear();
        self.search.applied = None;
        self.search.next = None;
        self.search.error = None;
        if self.session.is_some() && self.modal.is_none() {
            self.search.quick_open = true;
        }
        cx.notify();
    }

    // Quick search lives in the top bar; the full filter form remains available on demand.
    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.quick_open {
            // A second click on the same search button closes its popup.
            self.search.quick_open = false;
            cx.notify();
            return;
        }
        self.dismiss_mini_profile_now(window, cx);
        self.account_mini_open = false;
        self.dismiss_inbox_now(window, cx);
        if self.session.is_none() {
            return;
        }
        self.search.quick_open = true;
        let was_advanced = self.search.advanced_mode;
        self.search.advanced_mode = false;
        if !was_advanced {
            if let Some(scope) = self.search_context() {
                self.search.scope = scope;
            }
            // Re-opening starts from the current conversation, never old server results.
            self.search.generation += 1;
            self.search.searched = false;
            self.search.loading = false;
            self.search.results.clear();
            self.search.applied = None;
            self.search.next = None;
        }
        if self.server.is_some() && self.server_members.is_none() {
            self.refresh_server_members(cx);
        }
        self.search
            .query
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub(super) fn open_advanced_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        self.search.quick_open = false;
        self.search.advanced_mode = true;
        self.open_modal(ModalContent::Search, window, cx);
        self.search
            .query
            .update(cx, |input, cx| input.focus(window, cx));
    }

    pub(super) fn quick_scope(&mut self, scope: SearchScope, cx: &mut Context<Self>) {
        // Channel mode is available only inside a current conversation.
        if scope == SearchScope::Channel && self.channel.is_none() {
            return;
        }
        if scope == SearchScope::Server && self.server.is_none() {
            return;
        }
        self.search.scope = scope;
        self.search.generation += 1;
        self.search.searched = false;
        self.search.results.clear();
        self.search.applied = None;
        self.search.next = None;
        self.search.loading = false;
        cx.notify();
    }

    pub(super) fn run_search(&mut self, more: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if more && self.search.loading {
            return;
        }
        let read = |entity: &Entity<InputState>| entity.read(cx).value().trim().to_owned();
        let filters = if more {
            let Some(previous) = self.search.applied.clone() else {
                return;
            };
            previous
        } else {
            let mut content = read(&self.search.query);
            let mut author = if self.search.advanced_mode {
                read(&self.search.author)
            } else {
                String::new()
            };
            if author.is_empty() {
                if let Some((typed, remainder)) = author_prefix(&content) {
                    let selected = self
                        .search
                        .selected_author
                        .as_ref()
                        .filter(|selected| {
                            selected.token[1..].to_lowercase() == typed.to_lowercase()
                        })
                        .map(|selected| selected.user_id.clone());
                    let resolved = selected.or_else(|| {
                        let matches = self.author_suggestions(typed, 2, true);
                        (matches.len() == 1).then(|| matches[0].user_id.clone())
                    });
                    if let Some(user_id) = resolved {
                        author = user_id;
                        content = remainder.to_string();
                    }
                }
            }
            let mut next = SearchFilters {
                query: content,
                author,
                channel_name: if self.search.advanced_mode {
                    read(&self.search.channel_name)
                } else {
                    String::new()
                },
                from_date: if self.search.advanced_mode {
                    read(&self.search.from_date)
                } else {
                    String::new()
                },
                to_date: if self.search.advanced_mode {
                    read(&self.search.to_date)
                } else {
                    String::new()
                },
                exact: self.search.advanced_mode && self.search.exact,
                ..SearchFilters::default()
            };
            // A request can never escape the current server/DM. The scope is
            // mandatory even for advanced search, not merely a UI default.
            if let Some(server) = &self.server {
                if self.search.scope == SearchScope::Channel {
                    if let Some(channel) = &self.channel {
                        next.channel_id = channel.id.clone();
                    } else {
                        next.server_id = server.id.clone();
                    }
                } else {
                    next.server_id = server.id.clone();
                }
            } else if let Some(channel) = &self.channel {
                next.channel_id = channel.id.clone();
                next.channel_name.clear();
            } else {
                self.search.error =
                    Some(tr("search.open_a_server_or_conversation_to_search").into());
                cx.notify();
                return;
            }
            next
        };
        if (filters.query.is_empty() && filters.author.is_empty())
            || (!filters.query.is_empty() && filters.query.chars().count() < 2)
        {
            self.search.error = Some(tr("search.enter_two_characters_or_select_an_author").into());
            cx.notify();
            return;
        }
        let cursor = if more { self.search.next.clone() } else { None };
        if more && cursor.is_none() {
            return;
        }
        if !more {
            self.search.results.clear();
            self.search.next = None;
            self.search.applied = Some(filters.clone());
            self.search.searched = true;
        }
        self.search.generation += 1;
        let generation = self.search.generation;
        let account_revision = self.account_revision;
        let server_revision = self.server_revision;
        let channel_revision = self.channel_revision;
        self.search.loading = true;
        self.search.error = None;
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            api.search_messages(&session, &filters, cursor.as_deref())
                .await
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |view, cx| {
                if view.search.generation != generation
                    || view.account_revision != account_revision
                    || view.server_revision != server_revision
                    || view.channel_revision != channel_revision
                {
                    return;
                }
                view.search.loading = false;
                match result {
                    Ok(Ok(page)) => {
                        view.search.results.extend(page.items);
                        view.search.next = page.next_before_id;
                    }
                    Ok(Err(error)) => view.search.error = Some(error.to_string()),
                    Err(error) => view.search.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_search_result(
        &mut self,
        hit: SearchHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_channel = hit.message.channel_id.clone();
        let target_id = hit.message.id;
        self.search.quick_open = false;
        self.dismiss_modal_now(window, cx);
        if self
            .channel
            .as_ref()
            .is_some_and(|channel| channel.id == target_channel)
        {
            self.jump_to_message(target_id, cx);
            return;
        }
        if hit.is_dm {
            if let Some(dm) = self.home.find_dm(&target_channel) {
                self.search_jump_target = Some((target_channel, target_id));
                self.select_dm(dm, window, cx);
            } else if let Some(session) = self.session.clone() {
                let api = self.api.clone();
                let revision = self.account_revision;
                let task = self
                    .runtime
                    .spawn(async move { api.direct_messages(&session).await });
                cx.spawn_in(window, async move |view, cx| {
                    let result = task.await;
                    let _ = view.update_in(cx, |view, window, cx| {
                        if view.account_revision != revision {
                            return;
                        }
                        match result {
                            Ok(Ok(dms)) => {
                                let found = dms.iter().find(|dm| dm.id == target_channel).cloned();
                                view.home.replace_dms(dms);
                                if let Some(dm) = found {
                                    view.search_jump_target =
                                        Some((target_channel.clone(), target_id));
                                    view.select_dm(dm, window, cx);
                                } else {
                                    view.notice = Some(
                                        tr("search.conversation_is_no_longer_available").into(),
                                    );
                                }
                            }
                            Ok(Err(error)) => view.notice = Some(error.to_string()),
                            Err(error) => view.notice = Some(error.to_string()),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        } else if let Some(server_id) = hit.server_id {
            if let Some(server) = self
                .servers
                .iter()
                .find(|server| server.id == server_id)
                .cloned()
            {
                self.search_jump_target = Some((target_channel.clone(), target_id));
                if self
                    .server
                    .as_ref()
                    .is_some_and(|current| current.id == server_id)
                {
                    if let Some(channel) = self
                        .channels
                        .iter()
                        .find(|item| item.id == target_channel)
                        .cloned()
                    {
                        self.select_channel(channel, window, cx);
                    } else {
                        self.reload_layout(Some(target_channel), window, cx);
                    }
                } else {
                    self.select_server(server, window, cx);
                }
            } else {
                self.notice =
                    Some(tr("search.server_not_found_in_your_list_refresh_servers").into());
            }
        }
        cx.notify();
    }

    pub(super) fn quick_search_layer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let scope = self.search.scope;
        let current_server = self.server.is_some();
        let current_channel = self.channel.is_some();
        let query_text = self.search.query.read(cx).value().to_string();
        let author_typed = author_prefix(&query_text).map(|(name, _)| name.to_string());
        let author_options = author_typed
            .as_deref()
            .map(|name| self.author_suggestions(name, 6, false))
            .unwrap_or_default();
        let has_query = query_text.trim().chars().count() >= 2;
        let show_results = self.search.searched && self.search.applied.is_some();
        // Match the search input edge in the 42px top bar. Keep the popup out of
        // normal layout so opening it never resizes the workspace or the chat.
        div()
            .id("postline-quick-search")
            .debug_selector(|| "postline-quick-search".into())
            .absolute()
            .top(px(43.0))
            .right(px(12.0))
            .w(px(325.0))
            .max_w(gpui::relative(0.90))
            .max_h(px(510.0))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .bg(colors.popover)
            .border_1()
            .border_color(colors.border)
            .rounded(Theme::global(cx).radius)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                if view
                    .popover_triggers
                    .quick_search
                    .lock()
                    .ok()
                    .and_then(|bounds| *bounds)
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    return;
                }
                view.search.quick_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(if show_results {
                        tr("search.results")
                    } else {
                        tr("common.quick_search")
                    }),
            )
            .when(!show_results, |menu| {
                menu.when(current_server, |menu| {
                    menu.child(
                        quick_option(
                            "quick-server",
                            "#",
                            tr("search.on_this_server"),
                            tr("search.search_accessible_channels"),
                            scope == SearchScope::Server,
                            cx,
                        )
                        .on_click(
                            cx.listener(|view, _, _, cx| view.quick_scope(SearchScope::Server, cx)),
                        ),
                    )
                })
                .when(current_channel, |menu| {
                    menu.child(
                        quick_option(
                            "quick-channel",
                            "#",
                            if current_server {
                                tr("search.in_current_channel")
                            } else {
                                tr("search.in_this_conversation")
                            },
                            tr("search.only_this_conversation"),
                            scope == SearchScope::Channel || !current_server,
                            cx,
                        )
                        .on_click(
                            cx.listener(|view, _, _, cx| {
                                view.quick_scope(SearchScope::Channel, cx)
                            }),
                        ),
                    )
                })
                .child(
                    quick_option(
                        "quick-author",
                        "@",
                        tr("search.from_a_user"),
                        tr("search.insert_and_select_an_author"),
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.begin_author_query(window, cx);
                    })),
                )
                .when(author_typed.is_some(), |menu| {
                    menu.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(tr("search.authors_in_this_scope")),
                    )
                    .children(author_options.iter().enumerate().map(|(index, author)| {
                        let selected = author.clone();
                        Button::new(("quick-author-user", index))
                            .ghost()
                            .w_full()
                            .justify_start()
                            .child(format!("{}  (@{})", author.label, author.username))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.apply_author_suggestion(selected.clone(), window, cx);
                            }))
                    }))
                    .when(author_options.is_empty(), |menu| {
                        menu.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(tr("search.no_matching_author_will_be_searched_as_text")),
                        )
                    })
                })
                .when(has_query && (current_server || current_channel), |menu| {
                    menu.child(
                        Button::new("quick-search-now")
                            .w_full()
                            .justify_start()
                            .child(tr("search.search_messages_2"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.search.advanced_mode = false;
                                view.run_search(false, cx);
                            })),
                    )
                })
            })
            .when(show_results, |menu| {
                menu.child(
                    div()
                        .id("quick-search-results")
                        .max_h(px(355.0))
                        .overflow_y_scrollbar()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(self.search.results.iter().take(5).map(|hit| {
                                    let target = hit.clone();
                                    let place = if hit.is_dm {
                                        tr("common.direct_messages").to_owned()
                                    } else {
                                        format!("#{}", hit.channel_name)
                                    };
                                    Button::new(("quick-search-hit", hit.message.id))
                                        .ghost()
                                        .w_full()
                                        .h_auto()
                                        .justify_start()
                                        .px_2()
                                        .py_2()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .min_w(px(0.0))
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .font_weight(
                                                                    gpui::FontWeight::SEMIBOLD,
                                                                )
                                                                .truncate()
                                                                .child(hit.author_name.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(colors.muted_foreground)
                                                                .truncate()
                                                                .child(place),
                                                        ),
                                                )
                                                .child(div().text_sm().truncate().child(
                                                    if hit.message.content.is_empty() {
                                                        hit.message
                                                            .media
                                                            .first()
                                                            .map(|media| media.name().to_owned())
                                                            .unwrap_or_default()
                                                    } else {
                                                        hit.message.content.clone()
                                                    },
                                                )),
                                        )
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.open_search_result(target.clone(), window, cx);
                                        }))
                                }))
                                .when(
                                    !self.search.loading
                                        && self.search.results.is_empty()
                                        && self.search.error.is_none(),
                                    |column| {
                                        column.child(
                                            div()
                                                .p_2()
                                                .text_sm()
                                                .text_color(colors.muted_foreground)
                                                .child(tr("search.no_matches")),
                                        )
                                    },
                                ),
                        ),
                )
            })
            .children(self.search.error.iter().map(|error| {
                div()
                    .p_2()
                    .text_sm()
                    .text_color(colors.danger)
                    .child(error.clone())
            }))
            .when(self.search.loading, |menu| {
                menu.child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(tr("search.searching")),
                )
            })
            .child(div().h(px(1.0)).w_full().bg(colors.border))
            .child(
                quick_option(
                    "quick-more",
                    "⚙",
                    if show_results && (self.search.results.len() > 5 || self.search.next.is_some())
                    {
                        tr("search.all_results_and_filters")
                    } else {
                        tr("common.advanced_search")
                    },
                    tr("search.author_channel_dates_and_exact_match"),
                    false,
                    cx,
                )
                .on_click(cx.listener(|view, _, window, cx| view.open_advanced_search(window, cx))),
            )
    }

    pub(super) fn search_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Theme::global(cx).colors;
        let current_server = self.server.is_some();
        let current_channel = self.channel.is_some();
        let scope = self.search.scope;
        let applied_count = self.search.results.len();
        div()
            .size_full()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&self.search.query)),
                    )
                    .child(
                        Button::new("search-submit")
                            .disabled(self.search.loading)
                            .child(tr("common.search"))
                            .on_click(cx.listener(|view, _, _, cx| view.run_search(false, cx))),
                    )
                    .child(
                        Button::new("search-switch-simple")
                            .ghost()
                            .child(tr("search.simple_search"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.dismiss_modal_now(window, cx);
                                view.open_search(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .when(current_server, |bar| {
                        bar.child(
                            Button::new("search-server")
                                .ghost()
                                .selected(scope == SearchScope::Server)
                                .child(tr("search.current_server"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.quick_scope(SearchScope::Server, cx)
                                })),
                        )
                    })
                    .when(current_channel, |bar| {
                        bar.child(
                            Button::new("search-channel")
                                .ghost()
                                .selected(scope == SearchScope::Channel || !current_server)
                                .child(if current_server {
                                    tr("search.current_channel")
                                } else {
                                    tr("search.current_conversation")
                                })
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.quick_scope(SearchScope::Channel, cx)
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(filter_field(
                        tr("search.author"),
                        &self.search.author,
                        185.0,
                        cx,
                    ))
                    .child(filter_field(
                        tr("common.channel"),
                        &self.search.channel_name,
                        185.0,
                        cx,
                    ))
                    .child(filter_field(
                        tr("search.from_utc"),
                        &self.search.from_date,
                        145.0,
                        cx,
                    ))
                    .child(filter_field(
                        tr("search.to_utc"),
                        &self.search.to_date,
                        145.0,
                        cx,
                    )),
            )
            .child(
                Button::new("search-exact")
                    .ghost()
                    .selected(self.search.exact)
                    .child(if self.search.exact {
                        tr("search.exact_match_on")
                    } else {
                        tr("search.exact_match_off")
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.search.exact = !view.search.exact;
                        cx.notify();
                    })),
            )
            .child(div().h(px(1.0)).w_full().bg(colors.border))
            .children(self.search.error.iter().map(|error| {
                div()
                    .text_color(colors.danger)
                    .text_sm()
                    .child(error.clone())
            }))
            .child(div().text_xs().text_color(colors.muted_foreground).child(
                if self.search.loading {
                    tr("search.searching").to_owned()
                } else if !self.search.searched {
                    tr("search.enter_a_query_and_select_search").to_owned()
                } else {
                    format!("{}: {applied_count}", tr("search.found"))
                },
            ))
            .child(
                div()
                    .id("postline-search-results")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .pr_2()
                            .children(self.search.results.iter().map(|hit| {
                                let target = hit.clone();
                                let place = if hit.is_dm {
                                    format!(
                                        "{} · {}",
                                        tr("common.direct_messages"),
                                        hit.channel_name
                                    )
                                } else {
                                    format!(
                                        "{} · #{}",
                                        hit.server_name.as_deref().unwrap_or(""),
                                        hit.channel_name
                                    )
                                };
                                let time = message_time(&hit.message)
                                    .map(|time| {
                                        crate::locale::date(
                                            &time,
                                            crate::locale::DateStyle::DateTime,
                                        )
                                    })
                                    .unwrap_or_default();
                                Button::new(("search-result", hit.message.id))
                                    .ghost()
                                    .w_full()
                                    .h_auto()
                                    .p_3()
                                    .justify_start()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_2()
                                            .min_w(px(0.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        div()
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_sm()
                                                            .child(hit.author_name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(colors.muted_foreground)
                                                            .child(time),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(colors.muted_foreground)
                                                    .child(place),
                                            )
                                            .child(div().text_sm().max_w_full().truncate().child(
                                                if hit.message.content.is_empty() {
                                                    hit.message
                                                        .media
                                                        .first()
                                                        .map(|media| media.name().to_owned())
                                                        .unwrap_or_default()
                                                } else {
                                                    hit.message.content.clone()
                                                },
                                            )),
                                    )
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.open_search_result(target.clone(), window, cx);
                                    }))
                            }))
                            .when(
                                self.search.searched
                                    && !self.search.loading
                                    && self.search.results.is_empty()
                                    && self.search.next.is_none()
                                    && self.search.error.is_none(),
                                |column| {
                                    column.child(
                                        div()
                                            .text_color(colors.muted_foreground)
                                            .text_sm()
                                            .p_3()
                                            .child(tr("search.no_matches_found")),
                                    )
                                },
                            )
                            .when(self.search.next.is_some(), |column| {
                                column.child(
                                    Button::new("search-more")
                                        .disabled(self.search.loading)
                                        .child(tr("search.show_more"))
                                        .on_click(
                                            cx.listener(|view, _, _, cx| view.run_search(true, cx)),
                                        ),
                                )
                            }),
                    ),
            )
    }
}

fn filter_field(
    label: &'static str,
    input: &Entity<InputState>,
    width: f32,
    cx: &mut Context<Workspace>,
) -> impl IntoElement {
    let colors = Theme::global(cx).colors;
    div()
        .w(px(width))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(label),
        )
        .child(Input::new(input))
}

fn quick_option(
    id: &'static str,
    symbol: &'static str,
    title: &'static str,
    subtitle: &'static str,
    selected: bool,
    cx: &mut Context<Workspace>,
) -> Button {
    let muted = Theme::global(cx).colors.muted_foreground;
    Button::new(id)
        .ghost()
        .selected(selected)
        .w_full()
        .h_auto()
        .justify_start()
        .px_2()
        .py_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(24.0))
                        .flex_shrink_0()
                        .text_color(muted)
                        .text_lg()
                        .child(symbol),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .min_w(px(0.0))
                        .child(div().text_sm().child(title))
                        .child(div().text_xs().text_color(muted).child(subtitle)),
                ),
        )
}
