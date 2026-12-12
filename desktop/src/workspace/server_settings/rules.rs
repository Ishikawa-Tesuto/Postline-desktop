//! Rules editor (Patch 04B). A rules channel is a document, never a message
//! timeline. All updates use the revision checks enforced by server Patch 04A.
use crate::locale::tr;
use gpui::prelude::*;
use gpui::{div, AnyElement, Context, Entity, Window};
use gpui_component::{button::ButtonVariants, input::{Input, InputEvent, InputState},
    Disableable, Theme};
use postline_core::{RulesDocument, RulesImage, RulesRevision,
    RulesRevisionSummary, RulesSection, ServerRules};

use super::ServerSettings;
use crate::workspace::{modals::ModalContent, Workspace};

pub(super) struct RulesEditorSection {
    id: String,
    title: Entity<InputState>,
    body: Entity<InputState>,
    images: Vec<RulesImage>,
    image_url: Entity<InputState>,
    image_alt: Entity<InputState>,
}

#[derive(Default)]
pub(super) struct RulesEditor {
    pub(super) loaded: bool,
    loading: bool,
    prefetched: Option<ServerRules>,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
    pub(super) status: Option<String>,
    pub(super) snapshot: Option<ServerRules>,
    sections: Vec<RulesEditorSection>,
    saved: Option<RulesDocument>,
    history: Vec<RulesRevisionSummary>,
    history_request: u64,
    history_loading: bool,
    history_error: Option<String>,
    history_preview: Option<RulesRevision>,
    next_id: u64,
}

fn make_input(value: &str, multiline: bool, window: &mut Window,
    cx: &mut Context<Workspace>) -> Entity<InputState> {
    let input = cx.new(|cx| {
        let state = InputState::new(window, cx).default_value(value.to_owned());
        if multiline { state.auto_grow(4, 10) } else { state }
    });
    cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) { cx.notify(); }
    }).detach();
    input
}

impl RulesEditorSection {
    fn new(section: RulesSection, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            id: section.id,
            title: make_input(&section.title, false, window, cx),
            body: make_input(&section.body, true, window, cx),
            images: section.images,
            image_url: make_input("", false, window, cx),
            image_alt: make_input("", false, window, cx),
        }
    }
    fn document(&self, cx: &gpui::App) -> RulesSection {
        RulesSection {
            id: self.id.clone(),
            title: self.title.read(cx).value().to_string(),
            body: self.body.read(cx).value().to_string(),
            images: self.images.clone(),
        }
    }
}

fn initial_document() -> RulesDocument {
    RulesDocument { sections: vec![RulesSection {
        id: "introduction".to_owned(), title: String::new(),
        body: String::new(), images: Vec::new(),
    }] }
}

impl RulesEditor {
    fn install(&mut self, data: ServerRules,
        window: &mut Window, cx: &mut Context<Workspace>) {
        let doc = data.draft.as_ref().map(|d| d.document.clone())
            .or_else(|| data.published.as_ref().map(|p| p.document.clone()))
            .unwrap_or_else(initial_document);
        self.sections = doc.sections.iter().cloned()
            .map(|s| RulesEditorSection::new(s, window, cx)).collect();
        self.snapshot = Some(data);
        self.saved = Some(doc);
        self.loaded = true;
        self.busy = false;
        self.error = None;
        self.status = None;
        self.history_preview = None;
        self.next_id = 0;
    }

    pub(super) fn document(&self, cx: &gpui::App) -> RulesDocument {
        RulesDocument { sections: self.sections.iter().map(|s| s.document(cx)).collect() }
    }

    fn changed(&self, cx: &gpui::App) -> bool {
        self.saved.as_ref().is_some_and(|saved| self.document(cx) != *saved)
    }

    fn validate(&self, cx: &gpui::App) -> Result<RulesDocument, &'static str> {
        let document = self.document(cx);
        if document.sections.is_empty() || document.sections.len() > 24 { return Err(tr("rules.invalid")); }
        for section in &document.sections {
            if section.title.trim().is_empty() || section.title.chars().count() > 120
                || section.body.chars().count() > 12000 || section.images.len() > 8
                || (section.body.trim().is_empty() && section.images.is_empty()) {
                return Err(tr("rules.invalid"));
            }
        }
        Ok(document)
    }
    fn append_section(&mut self, window: &mut Window, cx: &mut Context<Workspace>) {
        if self.sections.len() >= 24 { return; }
        let id = loop {
            self.next_id += 1;
            let id = format!("section_{}", self.next_id);
            if !self.sections.iter().any(|s| s.id == id) { break id; }
        };
        self.sections.push(RulesEditorSection::new(RulesSection {
            id, title: String::new(), body: String::new(), images: Vec::new(),
        }, window, cx));
        self.error = None;
    }
}

impl ServerSettings {
    pub(super) fn has_unsaved_rules(&self, cx: &gpui::App) -> bool {
        self.rules_editor.loaded && self.rules_editor.changed(cx)
    }
}

impl Workspace {
    pub(super) fn load_rules_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_rules() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if settings.rules_editor.loading || settings.rules_editor.busy || settings.has_unsaved_rules(cx) { return; }
        if let Some(data) = settings.rules_editor.prefetched.take() {
            settings.rules_editor.install(data, window, cx);
            cx.notify();
            return;
        }
        settings.rules_editor.loading = true;
        settings.rules_editor.error = None;
        let id = settings.original.id.clone();
        let sequence = modal.sequence;
        let revision = self.server_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.server_rules(&session, &id).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                settings.rules_editor.loading = false;
                match result {
                    Ok(Ok(data)) if settings.page == super::SettingsPage::Rules || settings.rules_editor.loaded => {
                        settings.rules_editor.install(data, window, cx);
                    }
                    Ok(Ok(data)) => settings.rules_editor.prefetched = Some(data),
                    Ok(Err(error)) => settings.rules_editor.error = Some(error.to_string()),
                    Err(error) => settings.rules_editor.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        self.load_rules_editor_history(window, cx);
        cx.notify();
    }

    pub(super) fn save_rules_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_rules() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if settings.page != super::SettingsPage::Rules || settings.rules_editor.loading || settings.rules_editor.busy || !settings.rules_editor.loaded { return; }
        let doc = match settings.rules_editor.validate(cx) {
            Ok(doc) => doc,
            Err(error) => { settings.rules_editor.error = Some(error.to_owned()); cx.notify(); return; },
        };
        if !settings.rules_editor.changed(cx) { return; }
        let expected = settings.rules_editor.snapshot.as_ref()
            .and_then(|s| s.draft.as_ref().map(|d| d.revision)).unwrap_or(0);
        let id = settings.original.id.clone();
        let sequence = modal.sequence;
        let revision = self.server_revision;
        settings.rules_editor.busy = true;
        settings.rules_editor.error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.save_rules_draft(&session, &id, expected, &doc).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, _, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                settings.rules_editor.busy = false;
                match result {
                    Ok(Ok(saved)) => {
                        settings.rules_editor.saved = Some(saved.document.clone());
                        if let Some(snapshot) = &mut settings.rules_editor.snapshot {
                            snapshot.draft_revision = Some(saved.revision);
                            snapshot.draft = Some(saved);
                        }
                        settings.rules_editor.status = Some(tr("rules.saved").to_owned());
                        settings.rules_editor.error = None;
                    }
                    Ok(Err(error)) => settings.rules_editor.error = Some(
                        if postline_core::auth_error_code(&error) == Some("RULES_DRAFT_CHANGED") {
                            tr("rules.conflict").to_owned()
                        } else { error.to_string() }),
                    Err(error) => settings.rules_editor.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn publish_rules_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_rules() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if settings.page != super::SettingsPage::Rules || settings.rules_editor.loading || settings.rules_editor.busy || settings.has_unsaved_rules(cx) { return; }
        let Some(snapshot) = &settings.rules_editor.snapshot else { return; };
        let Some(draft) = &snapshot.draft else { return; };
        let expected_draft = draft.revision;
        let expected_published = snapshot.published_revision;
        let id = settings.original.id.clone();
        let revision = self.server_revision;
        let sequence = modal.sequence;
        settings.rules_editor.busy = true;
        settings.rules_editor.error = None;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.publish_rules(&session, &id, expected_draft, expected_published).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.server_revision != revision { return; }
                let mut refresh_history = false;
                {
                    let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                    let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                    settings.rules_editor.busy = false;
                    match result {
                        Ok(Ok(published)) => {
                            if let Some(snapshot) = &mut settings.rules_editor.snapshot {
                                snapshot.published_revision = published.revision;
                                snapshot.published = Some(published);
                            }
                            settings.rules_editor.status = Some(tr("rules.published").to_owned());
                            settings.rules_editor.error = None;
                            refresh_history = true;
                        }
                        Ok(Err(error)) => settings.rules_editor.error = Some(
                            if matches!(postline_core::auth_error_code(&error),
                                Some("RULES_DRAFT_CHANGED" | "RULES_PUBLISHED_CHANGED")) {
                                tr("rules.conflict").to_owned()
                            } else { error.to_string() }),
                        Err(error) => settings.rules_editor.error = Some(error.to_string()),
                    }
                }
                if refresh_history { view.load_rules_editor_history(window, cx); }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn load_rules_editor_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_rules() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        let editor = &mut settings.rules_editor;
        editor.history_request += 1;
        editor.history_loading = true;
        editor.history_error = None;
        let request_id = editor.history_request;
        let id = settings.original.id.clone();
        let sequence = modal.sequence;
        let revision = self.server_revision;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.rules_revisions(&session, &id).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, _, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                let editor = &mut settings.rules_editor;
                if editor.history_request != request_id { return; }
                editor.history_loading = false;
                match result {
                    Ok(Ok(history)) => editor.history = history,
                    Ok(Err(error)) => editor.history_error = Some(error.to_string()),
                    Err(error) => editor.history_error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn open_rules_history_revision(&mut self, number: u64,
        window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_rules() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if settings.page != super::SettingsPage::Rules || settings.rules_editor.loading || settings.rules_editor.busy { return; }
        settings.rules_editor.busy = true;
        let id = settings.original.id.clone();
        let revision = self.server_revision;
        let sequence = modal.sequence;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move { api.rules_revision(&session, &id, number).await });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, _, cx| {
                if view.server_revision != revision { return; }
                let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                settings.rules_editor.busy = false;
                match result {
                    Ok(Ok(revision)) => settings.rules_editor.history_preview = Some(revision),
                    Ok(Err(error)) => settings.rules_editor.error = Some(error.to_string()),
                    Err(error) => settings.rules_editor.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn create_rules_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_rules() { return; }
        let (Some(session), Some(modal)) = (self.session.clone(), self.modal.as_mut()) else { return; };
        let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
        if settings.page != super::SettingsPage::Rules || settings.rules_editor.loading || settings.rules_editor.busy || settings.rules_editor.snapshot
            .as_ref().is_some_and(|s| s.channel.is_some()) { return; }
        settings.rules_editor.busy = true;
        let id = settings.original.id.clone();
        let revision = self.server_revision;
        let sequence = modal.sequence;
        let api = self.api.clone();
        let request = self.runtime.spawn(async move {
            api.create_rules_channel(&session, &id, "Правила", None).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.server_revision != revision { return; }
                let mut refresh_layout = false;
                {
                    let Some(modal) = view.modal.as_mut().filter(|m| m.sequence == sequence) else { return; };
                    let ModalContent::ServerSettings(settings) = &mut modal.content else { return; };
                    settings.rules_editor.busy = false;
                    match result {
                        Ok(Ok(channel)) => {
                            if let Some(snapshot) = &mut settings.rules_editor.snapshot {
                                snapshot.channel = Some(channel);
                            }
                            refresh_layout = true;
                        }
                        Ok(Err(error)) => settings.rules_editor.error = Some(error.to_string()),
                        Err(error) => settings.rules_editor.error = Some(error.to_string()),
                    }
                }
                if refresh_layout { view.reload_layout(None, window, cx); }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn rules_section_body(&self, section: &RulesEditorSection, index: usize,
        pending: bool, cx: &mut Context<Self>) -> AnyElement {
        let colors = Theme::global(cx).colors;
        let count = self.modal.as_ref().and_then(|m| match &m.content {
            ModalContent::ServerSettings(s) => Some(s.rules_editor.sections.len()),
            _ => None,
        }).unwrap_or(0);
        div().w_full().flex().flex_col().gap_3().p_3().border_1().border_color(colors.border)
            .rounded(Theme::global(cx).radius)
            .child(div().flex().items_center().justify_between()
                .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(format!("{} {}", tr("rules.section"), index + 1)))
                .child(div().flex().gap_1()
                    .child(super::super::controls::labelled_action(("rules-up", index), "↑")
                        .disabled(pending || index == 0)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(ModalContent::ServerSettings(s)) = view.modal.as_mut().map(|m| &mut m.content) {
                                if index > 0 && index < s.rules_editor.sections.len() {
                                    s.rules_editor.sections.swap(index, index - 1); cx.notify();
                                }
                            }
                        })))
                    .child(super::super::controls::labelled_action(("rules-down", index), "↓")
                        .disabled(pending || index + 1 >= count)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(ModalContent::ServerSettings(s)) = view.modal.as_mut().map(|m| &mut m.content) {
                                if index + 1 < s.rules_editor.sections.len() {
                                    s.rules_editor.sections.swap(index, index + 1); cx.notify();
                                }
                            }
                        })))
                    .child(super::super::controls::labelled_action(("rules-remove", index), "×")
                        .disabled(pending || count < 2)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(ModalContent::ServerSettings(s)) = view.modal.as_mut().map(|m| &mut m.content) {
                                if s.rules_editor.sections.len() > 1 && index < s.rules_editor.sections.len() {
                                    s.rules_editor.sections.remove(index); cx.notify();
                                }
                            }
                        })))))
            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("rules.section_title")))
            .child(Input::new(&section.title).disabled(pending))
            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("rules.section_body")))
            .child(Input::new(&section.body).disabled(pending))
            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("rules.markdown_hint")))
            .children(section.images.iter().enumerate().map(|(i, image)| {
                div().flex().items_center().gap_2()
                    .child(div().flex_1().text_xs().child(format!("{} — {}", image.alt, image.url)))
                    .child(super::super::controls::labelled_action(("rules-image-remove", index * 8 + i), "×")
                        .disabled(pending)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(ModalContent::ServerSettings(s)) = view.modal.as_mut().map(|m| &mut m.content) {
                                if let Some(section) = s.rules_editor.sections.get_mut(index) {
                                    if i < section.images.len() { section.images.remove(i); cx.notify(); }
                                }
                            }
                        })))
            }))
            .when(section.images.len() < 8, |card| card
                .child(div().text_xs().child(tr("rules.add_image")))
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("rules.image_url")))
                .child(Input::new(&section.image_url).disabled(pending))
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("rules.image_alt")))
                .child(Input::new(&section.image_alt).disabled(pending))
                .child(super::super::controls::labelled_action(("rules-image-add", index), tr("common.add"))
                    .disabled(pending)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        let Some(ModalContent::ServerSettings(s)) = view.modal.as_mut().map(|m| &mut m.content) else { return; };
                        let Some(section) = s.rules_editor.sections.get_mut(index) else { return; };
                        let url = section.image_url.read(cx).value().trim().to_owned();
                        let alt = section.image_alt.read(cx).value().trim().to_owned();
                        let valid = url.starts_with("https://") && postline_core::valid_url(&url);
                        if !valid || url.len() > 2048 || alt.len() > 200 {
                            s.rules_editor.error = Some(tr("rules.image_invalid").to_owned());
                        } else {
                            section.images.push(RulesImage { url, alt });
                            section.image_url.update(cx, |i, cx| i.set_value("", window, cx));
                            section.image_alt.update(cx, |i, cx| i.set_value("", window, cx));
                            s.rules_editor.error = None;
                        }
                        cx.notify();
                    }))))
            .into_any_element()
    }

    pub(super) fn discard_rules_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ModalContent::ServerSettings(settings)) =
            self.modal.as_mut().map(|m| &mut m.content) else { return; };
        if settings.page != super::SettingsPage::Rules || settings.rules_editor.loading || settings.rules_editor.busy { return; }
        if let Some(saved) = settings.rules_editor.saved.clone() {
            settings.rules_editor.sections = saved.sections.into_iter()
                .map(|section| RulesEditorSection::new(section, window, cx)).collect();
            settings.rules_editor.error = None;
            settings.rules_editor.status = None;
            settings.error = None;
            cx.notify();
        }
    }

    pub(super) fn rules_editor_body(&self, settings: &ServerSettings,
        cx: &mut Context<Self>) -> AnyElement {
        let colors = Theme::global(cx).colors;
        let editor = &settings.rules_editor;
        let busy = editor.busy || editor.loading;
        if !editor.loaded {
            return div().w_full().flex().flex_col().gap_3()
                .child(super::super::modals::settings_page_intro(tr("rules.title"), tr("rules.description"), cx))
                .when(editor.loading, |page| page.child(super::loading_cards(cx)))
                .children(editor.error.iter().map(|error| div().text_sm().text_color(colors.danger).child(error.clone())))
                .when(!editor.loading, |page| page.child(
                    super::super::controls::labelled_action("rules-retry", tr("common.retry"))
                        .on_click(cx.listener(|view, _, window, cx| view.load_rules_editor(window, cx))),
                ))
                .into_any_element();
        }
        let doc_changed = editor.changed(cx);
        let has_draft = editor.snapshot.as_ref().and_then(|s| s.draft.as_ref()).is_some();
        let has_channel = editor.snapshot.as_ref().and_then(|s| s.channel.as_ref()).is_some();
        let published = editor.snapshot.as_ref().map(|s| s.published_revision).unwrap_or(0);
        let draft_rev = editor.snapshot.as_ref().and_then(|s| s.draft.as_ref().map(|d| d.revision));
        div().w_full().flex().flex_col().gap_4()
            .child(super::super::modals::settings_page_intro(tr("rules.title"), tr("rules.description"), cx))
            .when(!has_channel, |page| page.child(super::super::modals::settings_card(
                tr("rules.channel_title"), tr("rules.channel_description"), cx)
                .child(super::super::controls::labelled_action("rules-create-channel", tr("rules.create_channel"))
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, window, cx| view.create_rules_channel(window, cx)))))
            )
            .when(has_channel, |page| page.child(div().text_xs().text_color(colors.muted_foreground)
                .child(tr("rules.channel_created"))))
            .child(div().text_xs().text_color(colors.muted_foreground)
                .child(format!("{}: {} · {}: {}", tr("rules.draft_version"), draft_rev.unwrap_or(0),
                    tr("rules.published_version"), published)))
            .children(editor.error.iter().map(|error| div().text_sm().text_color(colors.danger).child(error.clone())))
            .children(editor.status.iter().map(|status| div().text_sm().child(status.clone())))
            .children(editor.sections.iter().enumerate().map(|(i, section)|
                self.rules_section_body(section, i, busy, cx)))
            .child(div().flex().flex_wrap().gap_2()
                .child(super::super::controls::labelled_action("rules-add-section", tr("rules.add_section"))
                    .disabled(busy || editor.sections.len() >= 24)
                    .on_click(cx.listener(|view, _, window, cx| {
                        if let Some(ModalContent::ServerSettings(settings)) = view.modal.as_mut().map(|m| &mut m.content) {
                            settings.rules_editor.append_section(window, cx);
                            cx.notify();
                        }
                    })))
                .child(super::super::controls::labelled_action("rules-reload", tr("onboarding.reload"))
                    .disabled(busy || doc_changed)
                    .on_click(cx.listener(|view, _, window, cx| view.load_rules_editor(window, cx))))
                .child(super::super::controls::labelled_action("rules-publish", tr("rules.publish"))
                    .primary()
                    .disabled(busy || doc_changed || !has_draft)
                    .on_click(cx.listener(|view, _, window, cx| view.publish_rules_editor(window, cx)))))
            .when_some(editor.snapshot.as_ref().and_then(|s| s.published.as_ref()), |page, revision| {
                page.child(super::super::modals::settings_card(tr("rules.published_title"),
                    tr("rules.published_description"), cx)
                    .child(Self::rules_document_view(&revision.document, cx)))
            })
            .when(editor.history_loading || editor.history_error.is_some() || !editor.history.is_empty(), |page| page.child(
                super::super::modals::settings_card(tr("rules.history"), tr("rules.history_description"), cx)
                    .when(editor.history_loading, |card| card.child(
                        div().text_sm().text_color(colors.muted_foreground).child(tr("common.loading"))
                    ))
                    .when_some(editor.history_error.as_ref(), |card, error| card
                        .child(div().text_sm().text_color(colors.danger).child(error.clone()))
                        .child(super::super::controls::labelled_action("rules-history-retry", tr("common.retry"))
                            .on_click(cx.listener(|view, _, window, cx| view.load_rules_editor_history(window, cx)))))
                    .children(editor.history.iter().enumerate().map(|(index, entry)| {
                        let number = entry.revision;
                        super::super::controls::navigation_row(("rules-revision", index),
                            format!("#{} · {}", number, entry.published_by))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, window, cx|
                                view.open_rules_history_revision(number, window, cx)))
                    }))
                    .when_some(editor.history_preview.as_ref(), |card, revision| card
                        .child(div().text_sm().child(format!("#{}", revision.revision)))
                        .child(Self::rules_document_view(&revision.document, cx)))
            ))
            .into_any_element()
    }

    /// Render escaped text with line breaks; no raw HTML or external image
    /// fetching is performed. Markdown source remains editable in the draft.
    pub(crate) fn rules_document_view(document: &RulesDocument, cx: &mut Context<Self>) -> AnyElement {
        let colors = Theme::global(cx).colors;
        div().w_full().flex().flex_col().gap_3()
            .children(document.sections.iter().enumerate().map(|(index, section)| {
                div().w_full().flex().flex_col().gap_2().p_3().border_1().border_color(colors.border)
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("{}. {}", index + 1, section.title)))
                    .child(div().w_full().flex().flex_col().gap_1().children(
                        section.body.lines().map(|line| div().text_sm().child(line.to_owned()))))
                    .children(section.images.iter().map(|img| {
                        div().text_xs().text_color(colors.muted_foreground)
                            .child(format!("{} — {}", img.alt, img.url))
                    }))
            }))
            .into_any_element()
    }
}
