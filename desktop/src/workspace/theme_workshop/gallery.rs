//! The catalog is a read-only gallery until an explicit edit or apply action.
//! Artwork is rendered from data-only palette tokens (no file I/O or texture uploads).
use super::*;
use gpui::{Div, FontWeight};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum GalleryTab {
    #[default]
    All,
    Personal,
    Background,
}

const GRID_GAP: f32 = 12.;
const CARD_PADDING: f32 = 12.;
const ART_INSET: f32 = 10.; // Fits even the maximum 32px corner.

fn grid_dimensions(available: f32) -> (f32, usize, f32) {
    let width = (available - 8.).max(0.);
    let count = columns(width);
    let card = (width - GRID_GAP * (count - 1) as f32) / count as f32;
    (width, count, card)
}

fn columns(width: f32) -> usize {
    if width >= 1120. { 3 } else if width >= 760. { 2 } else { 1 }
}

fn description(document: &Document) -> &str {
    if !document.description.is_empty() {
        return &document.description;
    }
    tr(match document.id.as_str() {
        "paper-a3" => "themes.gallery.paper",
        "frutiger-aero" => "themes.gallery.aero",
        "discord" => "themes.gallery.discord",
        "midnight-observatory" => "themes.gallery.observatory",
        "sakura-ink" => "themes.gallery.sakura",
        "bash" => "themes.gallery.bash",
        "amber-terminal" => "themes.gallery.terminal",
        "crystal-y2k" => "themes.gallery.crystal",
        "graphite-studio" => "themes.gallery.graphite",
        "copper-atelier" => "themes.gallery.copper",
        _ => "themes.gallery.no_description",
    })
}

fn author(document: &Document, builtin: bool) -> &str {
    if builtin { "Postline" }
    else if document.author.is_empty() { tr("themes.gallery.unknown_author") }
    else { &document.author }
}

impl Workspace {
    /// Escape/header Back returns to the gallery, keeping in-memory drafts.
    pub(in crate::workspace) fn dismiss_theme_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.workshop_busy(cx) { return true; }
        if self.theme_workshop.page == Page::Editor {
            self.return_to_theme_gallery(window, cx);
            return true;
        }
        false
    }

    pub(super) fn return_to_theme_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) { return; }
        self.update_theme_preview(cx);
        self.theme_workshop.page = Page::Gallery;
        self.theme_workshop.preview = Preview::Active;
        self.theme_workshop.preview_generation += 1;
        self.theme_workshop.preview_pending = false;
        self.theme_workshop.picker = None;
        self.theme_workshop.delete_target = None;
        self.theme_workshop.error = None;
        self.theme_workshop.feedback = None;
        if let Some(modal) = &self.modal { modal.focus.focus(window); }
        cx.notify();
    }

    fn create_gallery_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) { return; }
        let mut document = themes::paper();
        document.id = themes::new_id();
        document.name = tr("themes.gallery.new_theme").into();
        let id = document.id.clone();
        self.theme_workshop.editors.insert(id.clone(), Editor::for_device(document, window, cx));
        self.select_workshop_theme(id, window, cx);
    }

    /// Apply a saved theme, never an editor draft. No device-layout or mode mutation.
    fn apply_gallery_theme(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) || self.theme_workshop.page != Page::Gallery { return; }
        let mut catalog = cx.global::<ThemeLibrary>().catalog.clone();
        if catalog.active == id || catalog.get(&id).is_none() { return; }
        catalog.active = id;
        if let Err(error) = catalog.validate() {
            self.theme_workshop.error = Some(error);
            cx.notify();
            return;
        }
        let Some(path) = cx.global::<ThemeLibrary>().path.clone() else {
            self.theme_workshop.error = Some(tr("themes.configuration_directory_unavailable").into());
            cx.notify();
            return;
        };
        cx.global_mut::<ThemeLibrary>().pending = true;
        self.theme_workshop.error = None;
        self.theme_workshop.feedback = None;
        let saved = catalog.clone();
        let request = self.runtime.spawn_blocking(move || themes::write_json(&path, &saved));
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                cx.global_mut::<ThemeLibrary>().pending = false;
                match result {
                    Ok(Ok(())) => {
                        let library = cx.global_mut::<ThemeLibrary>();
                        library.catalog = catalog;
                        library.load_error = None;
                        ThemeLibrary::apply_active(window, cx);
                        view.theme_workshop.feedback = Some(tr("themes.gallery.applied").into());
                    }
                    Ok(Err(error)) => view.theme_workshop.error = Some(error.to_string()),
                    Err(error) => view.theme_workshop.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn theme_gallery_art(&self, document: &Document, dark: bool, width: f32, _cx: &gpui::App) -> Div {
        let radius = px(f32::from(document.geometry.large_radius));
        let inset = ART_INSET;
        let available = (width - 2. * inset).max(0.);
        div().w(px(width)).min_w(px(0.)).flex_shrink_0().p(px(inset)).rounded(radius).overflow_hidden()
            .bg(themes::surface_for(themes::Surface::Canvas, document, dark))
            .child(super::preview_scene::workspace_scene(document, dark, available, 0.65))
    }

    fn theme_gallery_card(&self, document: &Document, saved: bool, active: bool, width: f32, cx: &mut Context<Self>) -> Div {
        let colors = Theme::global(cx).colors;
        let radius = Theme::global(cx).radius;
        let busy = self.workshop_busy(cx);
        let builtin = themes::builtins().iter().any(|entry| entry.id == document.id);
        let id = document.id.clone();
        let edit_id = id.clone();
        let pending_draft = self.theme_workshop.editors.get(&id)
            .is_some_and(|editor| editor.document(cx) != editor.original);
        div().w(px(width)).flex_shrink_0().min_w(px(0.)).flex().flex_col().gap(px(8.)).p(px(CARD_PADDING)).rounded(radius).overflow_hidden()
            .bg(colors.sidebar).border_1().border_color(if active { colors.primary } else { colors.border })
            .child(self.theme_gallery_art(document, self.theme_workshop.gallery_dark, (width - 2. * CARD_PADDING - 2.).max(0.), cx))
            .child(div().flex().items_center().gap_2().min_w(px(0.)).text_size(px(16.)).line_height(px(22.))
                .child(div().flex_1().min_w(px(0.)).truncate().font_weight(FontWeight::SEMIBOLD).child(document.name.clone())))
            .child(div().text_size(px(12.)).line_height(px(18.)).text_color(colors.muted_foreground).truncate().child(
                crate::locale::tf!("themes.gallery.by_author", author = author(document, builtin))))
            .child(div().text_size(px(14.)).line_height(px(20.)).h(px(60.)).overflow_hidden().line_clamp(3).child(description(document).to_owned()))
            .child(div().flex().items_center().justify_between().gap_1().min_h(px(18.)).text_size(px(12.)).line_height(px(18.)).text_color(colors.muted_foreground)
                .child(if !saved { tr("themes.gallery.draft") } else if builtin { tr("themes.gallery.builtin_one") } else { tr("themes.gallery.custom_one") })
                .when(saved && pending_draft, |row| row.child(tr("themes.unsaved"))))
            .child(div().flex().items_center().gap(px(8.)).mt_auto()
                .when(width < 320. || pending_draft, |actions| actions.flex_wrap())
                .when(width >= 320. && !pending_draft, |actions| actions.h(px(34.)).flex_shrink_0())
                .child(controls::labelled_action(gpui::SharedString::from(format!("gallery-edit-{edit_id}")), if !saved || pending_draft { tr("themes.gallery.continue_editing") } else { tr("common.edit") })
                    .h(px(34.)).px(px(12.)).disabled(busy).on_click(cx.listener(move |view, _, window, cx| view.select_workshop_theme(edit_id.clone(), window, cx))))
                .when(saved, |row| row.child(controls::labelled_action(gpui::SharedString::from(format!("gallery-apply-{id}")), if active { tr("themes.currently_active") } else { tr("common.apply") })
                    .primary().h(px(34.)).px(px(12.)).disabled(busy || active).on_click(cx.listener(move |view, _, window, cx| view.apply_gallery_theme(id.clone(), window, cx))))))
    }

    pub(super) fn theme_gallery_body(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let colors = Theme::global(cx).colors;
        let busy = self.workshop_busy(cx);
        let library = cx.global::<ThemeLibrary>();
        let active = library.catalog.active.clone();
        let active_name = library.effective_ref().name.clone();
        let tab = self.theme_workshop.gallery_tab;
        let mut groups = Vec::new();
        let mut drafts: Vec<_> = self.theme_workshop.editors.iter()
            .filter(|(id, _)| library.catalog.get(id).is_none())
            .map(|(_, editor)| parameters::preview_document(editor.document(cx), &editor.preview_document)).collect();
        drafts.sort_by(|a, b| a.id.cmp(&b.id));
        groups.push(("themes.gallery.drafts", drafts, false));
        // Keep the clicked card under the pointer when the active theme changes.
        groups.push(("themes.gallery.custom", library.catalog.themes.clone(), true));
        if tab == GalleryTab::All {
            groups.push(("themes.gallery.builtin", themes::builtins().to_vec(), true));
        }
        let (width, count, card_width) = grid_dimensions(super::studio_layout::available_width(window));
        let mut grid = div().w(px(width)).min_w(px(0.)).flex_shrink_0().flex().flex_col().gap(px(16.));
        if tab == GalleryTab::Background {
            grid = grid.child(self.wallpaper_card(cx));
            groups.clear();
        } else if groups.iter().all(|(_, docs, _)| docs.is_empty()) {
            grid = grid.child(div().py_4().text_sm().text_color(colors.muted_foreground).child(tr("wallpaper.empty_library")));
        }
        for (heading, documents, saved) in groups {
            if documents.is_empty() { continue; }
            grid = grid.child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(tr(heading)));
            for row in documents.chunks(count) {
                let mut line = div().flex().flex_shrink_0().gap(px(GRID_GAP)).w(px(width)).min_w(px(0.));
                for document in row {
                    line = line.child(self.theme_gallery_card(document, saved, saved && document.id == active, card_width, cx));
                }
                grid = grid.child(line);
            }
        }
        div().size_full().min_w(px(0.)).min_h(px(0.)).flex().flex_col().gap(px(12.))
            .child(div().flex().flex_wrap().items_center().justify_between().gap_2()
                .child(controls::segmented_control("gallery-tabs", [
                    (tr("themes.library_heading"), tab == GalleryTab::All),
                    (tr("wallpaper.personal"), tab == GalleryTab::Personal),
                    (tr("wallpaper.title"), tab == GalleryTab::Background),
                ], cx, |index, button| button.disabled(busy).on_click(cx.listener(move |view, _, _, cx| {
                    view.theme_workshop.gallery_tab = [GalleryTab::All, GalleryTab::Personal, GalleryTab::Background][index];
                    cx.notify();
                }))))
                .when(tab != GalleryTab::Background, |header| header.child(div().flex().flex_wrap().gap_2()
                    .child(controls::labelled_action("gallery-import", tr("themes.import")).disabled(busy)
                        .on_click(cx.listener(|view, _, window, cx| view.import_workshop_theme(window, cx))))
                    .child(controls::labelled_action("gallery-create", tr("themes.gallery.create")).primary().disabled(busy)
                        .on_click(cx.listener(|view, _, window, cx| view.create_gallery_theme(window, cx)))))))
            .when(tab != GalleryTab::Background, |page| page.child(div().flex().flex_wrap().items_center().gap_2()
                .child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.studio.preview_palette")))
                .child(controls::segmented_control("gallery-mode", [(tr("themes.light_palette"), !self.theme_workshop.gallery_dark), (tr("themes.dark_palette"), self.theme_workshop.gallery_dark)], cx,
                    |index, button| button.disabled(busy).on_click(cx.listener(move |view, _, _, cx| {
                        view.theme_workshop.gallery_dark = index == 1;
                        cx.notify();
                    }))))
                .child(div().flex_1().min_w(px(0.)).truncate().text_sm().child(format!("{} · {}", tr("themes.currently_active"), active_name)))))
            .child(div().id(("theme-gallery-scroll", tab as usize)).flex_1().min_h(px(0.)).min_w(px(0.)).overflow_y_scroll().overflow_x_hidden().pr(px(8.)).child(grid))
            .children(self.theme_workshop.error.iter().chain(cx.global::<ThemeLibrary>().load_error.iter()).map(|error| div().text_sm().text_color(colors.danger).child(error.clone())))
            .children(self.theme_workshop.feedback.iter().map(|message| div().text_sm().text_color(colors.muted_foreground).child(message.clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gallery_columns_adapt_to_window_width() {
        assert_eq!(columns(450.), 1);
        assert_eq!(columns(759.), 1);
        assert_eq!(columns(760.), 2);
        assert_eq!(columns(1119.), 2);
        assert_eq!(columns(1120.), 3);
    }
    #[test]
    fn gallery_preserves_card_widths_and_preview_insets() {
        for available in [0., 320., 760., 810., 1120., 1246.] {
            let (width, count, card) = grid_dimensions(available);
            assert!(card >= 0.);
            let used = card * count as f32 + GRID_GAP * (count - 1) as f32;
            assert!((used - width).abs() < 0.001);
        }
        assert_eq!(grid_dimensions(1246.).1, 3);
        assert!(ART_INSET >= crate::ui::corner_inset(32.));
        assert!(CARD_PADDING >= crate::ui::corner_inset(24.));
    }

    #[test]
    fn metadata_round_trips_and_legacy_documents_load() {
        let mut document = themes::paper();
        let legacy = serde_json::to_value(&document).unwrap();
        assert!(legacy.get("author").is_none());
        assert!(legacy.get("description").is_none());
        assert_eq!(serde_json::from_value::<Document>(legacy).unwrap(), document);
        document.author = "Theme creator".into();
        document.description = "Custom theme".into();
        assert!(document.validate().is_ok());
        let round_trip: Document = serde_json::from_value(serde_json::to_value(&document).unwrap()).unwrap();
        assert_eq!(round_trip, document);
        document.description = "x".repeat(241);
        assert!(document.validate().is_err());
        document.description.clear();
        document.author = "x\n".into();
        assert!(document.validate().is_err());
    }
}
