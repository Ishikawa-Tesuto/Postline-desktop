//! Editing is local; only Apply writes the catalog. Preview never writes files.
mod gallery;
mod background;
mod picker;
mod workbench;
mod parameters;
mod fields;
mod studio_layout;
mod preview_scene;
use studio_layout::{SidePane, StudioLayout};
use super::{controls, modals::ModalContent, Workspace};
use crate::ui::controls::Button;
use crate::{
    appearance::{
        themes::{self, Document, Layout, Side, ThemeLibrary, COLOR_KEYS},
        AppearancePreferences, Panel,
    },
    locale::tr,
    server_icons::{ROTATE_LEFT, TRASH},
};
use gpui::{
    div, prelude::*, px, Context, Entity, IntoElement, PathPromptOptions, Window,
};
use gpui_component::{
    button::ButtonVariants,
    input::{Input, InputEvent, InputState},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    Disableable, Selectable, Theme,
};
use std::{collections::HashMap, time::Duration};

struct Editor {
    wallpaper_source: String,
    original: Document,
    draft: Document,
    // Last valid snapshot, owned by this editor, never by ThemeLibrary.
    preview_document: Document,
    name: Entity<InputState>,
    author: Entity<InputState>,
    description: Entity<InputState>,
    colors: [Vec<Entity<InputState>>; 2],
    component_colors: [Vec<Entity<InputState>>; 2],
    sliders: Vec<(Metric, Entity<SliderState>)>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Metric {
    Radius,
    LargeRadius,
    MediaRadius,
    FrameRadius,
    Presence,
    Font,
    Width(Panel),
    Popup(bool, PopupMetric),
    Control(ControlMetric),
    Surface(SurfaceMetric),
    Frame(themes::FrameTarget),
    Motion(themes::MotionKind),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum SurfaceMetric { CanvasAngle, PanelAngle, ToolbarAngle, PanelLift, ToolbarLift }
#[derive(Clone, Copy, PartialEq, Eq)]
enum PopupMetric {
    Radius,
    Row,
    Padding,
    Enter,
    Exit,
    Offset,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlMetric {
    Radius,
    Height,
    Row,
    Padding,
}

#[derive(Default)]
pub(super) struct Workshop {
    editors: HashMap<String, Editor>,
    page: Page,
    gallery_dark: bool,
    gallery_tab: gallery::GalleryTab,
    selected: String,
    dark: bool,
    section: Section,
    motion_detail: Option<themes::MotionKind>,
    picker: Option<usize>,
    picker_position: Option<gpui::Point<gpui::Pixels>>,
    delete_target: Option<String>,
    hue: f32,
    preview: Preview,
    compact_preview: bool,
    studio_layout: StudioLayout,
    preview_pending: bool,
    preview_generation: u64,
    pub io_pending: bool,
    operation: u64,
    pub error: Option<String>,
    pub feedback: Option<String>,
    bench: workbench::Bench,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Gallery,
    Editor,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Section {
    Identity,
    #[default]
    Palette,
    Surfaces,
    Geometry,
    Typography,
    Layout,
    Controls,
    Menus,
    Popovers,
    Motion,
}

impl Section {
    const ALL: [Self; 10] = [
        Self::Identity, Self::Palette, Self::Surfaces, Self::Geometry, Self::Typography, Self::Layout, Self::Controls, Self::Menus, Self::Popovers, Self::Motion,
    ];

    fn label(self) -> &'static str {
        tr(match self {
            Self::Identity => "themes.gallery.identity",
            Self::Palette => "themes.colors",
            Self::Surfaces => "themes.surfaces",
            Self::Geometry => "themes.geometry",
            Self::Typography => "themes.studio.typography",
            Self::Layout => "themes.ux.layout",
            Self::Controls => "themes.controls",
            Self::Menus => "themes.menus",
            Self::Popovers => "themes.popovers",
            Self::Motion => "themes.motion.section",
        })
    }

    fn includes(self, metric: Metric) -> bool {
        self.groups().iter().any(|group| group.includes(metric))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Preview {
    #[default]
    Draft,
    Original,
    Active,
}

impl Preview {
    const ALL: [(Self, &'static str); 3] = [
        (Self::Draft, "themes.preview_draft"),
        (Self::Original, "themes.preview_original"),
        (Self::Active, "themes.preview_active"),
    ];

    /// Select only the local sample source. The active document and device layout
    /// are inputs, not mutable state; comparing never changes them.
    fn resolve(self, draft: &Document, original: &Document, active: &Document,
        editor_dark: bool, active_dark: bool, device_layout: Layout) -> themes::PreviewStyle {
        let (document, dark) = match self {
            Self::Draft => (draft.clone(), editor_dark),
            Self::Original => (original.clone(), editor_dark),
            Self::Active => {
                let mut document = active.clone();
                document.layout = device_layout;
                (document, active_dark)
            }
        };
        themes::PreviewStyle::new(document, dark)
    }
}
impl Editor {
    fn for_device(mut document: Document, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        document.layout = Layout::current(cx);
        Self::new(document, window, cx)
    }

    fn new(document: Document, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let make_input = |text: String, window: &mut Window, cx: &mut Context<Workspace>| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
            cx.subscribe(&input, |view, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    view.queue_theme_preview(cx);
                    cx.notify();
                }
            })
            .detach();
            input
        };
        let name = make_input(document.name.clone(), window, cx);
        let author = make_input(document.author.clone(), window, cx);
        let description = make_input(document.description.clone(), window, cx);
        let color_inputs = |range: std::ops::Range<usize>, window: &mut Window, cx: &mut Context<Workspace>| {
            [false, true].map(|dark| {
                range.clone().map(|index| {
                    make_input(parameters::color_value(&document, dark, index).to_owned(), window, cx)
                }).collect()
            })
        };
        let colors = color_inputs(0..COLOR_KEYS.len(), window, cx);
        let component_colors = color_inputs(COLOR_KEYS.len()..parameters::COLOR_COUNT, window, cx);
        let metrics = parameters::editor_metrics();
        let id = document.id.clone();
        let sliders = metrics
            .into_iter()
            .map(|metric| {
                let (min, max) = metric.range();
                let value = metric.value(&document);
                let slider = cx.new(|_| {
                    SliderState::new()
                        .max(max)
                        .min(min)
                        .step(1.)
                        .default_value(value)
                });
                let id = id.clone();
                cx.subscribe(&slider, move |view, _, event: &SliderEvent, cx| {
                    if let SliderEvent::Change(SliderValue::Single(value)) = event {
                        if let Some(editor) = view.theme_workshop.editors.get_mut(&id) {
                            metric.set(&mut editor.draft, Some(*value));
                        }
                        view.queue_theme_preview(cx);
                        cx.notify();
                    }
                })
                .detach();
                (metric, slider)
            })
            .collect();
        Self {
            wallpaper_source: document.id.clone(),
            original: document.clone(),
            preview_document: document.clone(),
            draft: document,
            name,
            author,
            description,
            colors,
            component_colors,
            sliders,
        }
    }
    fn document(&self, cx: &gpui::App) -> Document {
        let mut document = self.draft.clone();
        document.name = self.name.read(cx).value().trim().to_string();
        document.author = self.author.read(cx).value().trim().to_string();
        document.description = self.description.read(cx).value().trim().to_string();
        for dark in [false, true] {
            for index in 0..parameters::COLOR_COUNT {
                let value = self.color_input(dark, index).read(cx).value().trim().to_owned();
                parameters::set_color(&mut document, dark, index, value);
            }
        }
        document
    }
    fn color_input(&self, dark: bool, index: usize) -> &Entity<InputState> {
        if index < COLOR_KEYS.len() {
            &self.colors[dark as usize][index]
        } else {
            &self.component_colors[dark as usize][index - COLOR_KEYS.len()]
        }
    }

    fn sync_sliders(&self, section: Section, window: &mut Window, cx: &mut Context<Workspace>) {
        for (metric, slider) in &self.sliders {
            if section.includes(*metric) {
                slider.update(cx, |slider, cx| slider.set_value(metric.value(&self.draft), window, cx));
            }
        }
    }

    fn rebase_device_layout(&mut self, layout: Layout, window: &mut Window, cx: &mut Context<Workspace>) {
        if self.draft.layout == self.original.layout && self.draft.layout != layout {
            self.original.layout = layout;
            self.draft.layout = layout;
            self.sync_sliders(Section::Layout, window, cx);
        }
    }
}
impl Workspace {
    pub(super) fn show_theme_workshop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_workshop.page = Page::Gallery;
        self.theme_workshop.gallery_tab = gallery::GalleryTab::All;
        self.theme_workshop.gallery_dark = Theme::global(cx).mode.is_dark();
        self.theme_workshop.preview_generation += 1;
        self.theme_workshop.preview_pending = false;
        self.theme_workshop.preview = Preview::Active;
        self.theme_workshop.picker = None;
        self.theme_workshop.error = None;
        self.theme_workshop.feedback = None;
        self.open_modal(ModalContent::ThemeWorkshop, window, cx);
    }
    pub(super) fn theme_workshop_editing(&self) -> bool {
        self.theme_workshop.page == Page::Editor
    }
    pub(super) fn workshop_busy(&self, cx: &gpui::App) -> bool {
        self.theme_workshop.io_pending || cx.global::<ThemeLibrary>().pending || cx.global::<crate::appearance::wallpaper::Wallpaper>().busy
    }
    fn select_workshop_theme(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) {
            return;
        }
        if !self.theme_workshop.editors.contains_key(&id) {
            if let Some(document) = cx.global::<ThemeLibrary>().catalog.get(&id) {
                self.theme_workshop
                    .editors
                    .insert(id.clone(), Editor::for_device(document, window, cx));
            }
        }
        if !self.theme_workshop.editors.contains_key(&id) { return; }
        self.ensure_workbench(window, cx);
        self.theme_workshop.page = Page::Editor;
        self.theme_workshop.preview = Preview::Draft;
        self.theme_workshop.preview_generation += 1;
        self.theme_workshop.preview_pending = false;
        self.theme_workshop.dark = self.theme_workshop.gallery_dark;
        self.theme_workshop.compact_preview = false;
        self.theme_workshop.section = Section::Identity;
        let layout = Layout::current(cx);
        if let Some(editor) = self.theme_workshop.editors.get_mut(&id) {
            editor.rebase_device_layout(layout, window, cx);
        }
        self.theme_workshop.delete_target = None;
        self.theme_workshop.selected = id;
        self.theme_workshop.picker = None;
        self.theme_workshop.error = None;
        self.theme_workshop.feedback = None;
        self.preview_theme_now(window, cx);
        cx.notify();
    }
    fn clone_workshop_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self
            .theme_workshop
            .editors
            .get(&self.theme_workshop.selected)
        else {
            return;
        };
        let mut document = editor.document(cx);
        if document.validate().is_err() { return; }
        document.id = themes::new_id();
        document.name = format!(
            "{} {}",
            document.name.chars().take(48).collect::<String>(),
            tr("themes.copy")
        );
        let id = document.id.clone();
        let source = editor.wallpaper_source.clone();
        let mut copy = Editor::new(document, window, cx);
        copy.wallpaper_source = source;
        self.theme_workshop.editors.insert(id.clone(), copy);
        self.select_workshop_theme(id, window, cx);
    }
    fn delete_workshop_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) {
            return;
        }
        let Some(id) = self.theme_workshop.delete_target.take() else {
            return;
        };
        if id != self.theme_workshop.selected || themes::builtin(&id).is_some() {
            return;
        }
        let mut catalog = cx.global::<ThemeLibrary>().catalog.clone();
        if catalog.get(&id).is_none() {
            self.finish_theme_deletion(&id, window, cx);
            return;
        }
        if let Err(error) = catalog.remove(&id) {
            self.theme_workshop.error = Some(error);
            cx.notify();
            return;
        }
        let Some(path) = cx.global::<ThemeLibrary>().path.clone() else {
            self.theme_workshop.error =
                Some(tr("themes.configuration_directory_unavailable").into());
            cx.notify();
            return;
        };
        cx.global_mut::<ThemeLibrary>().pending = true;
        self.theme_workshop.error = None;
        let saved = catalog.clone();
        let removed = id.clone();
        let request = self.runtime.spawn_blocking(move || {
            themes::write_json(&path, &saved)?;
            crate::appearance::wallpaper::forget_theme(&path, &removed);
            Ok::<_, std::io::Error>(())
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                cx.global_mut::<ThemeLibrary>().pending = false;
                match result {
                    Ok(Ok(())) => {
                        let active_changed = cx.global::<ThemeLibrary>().catalog.active != catalog.active;
                        cx.global_mut::<ThemeLibrary>().catalog = catalog;
                        view.finish_theme_deletion(&id, window, cx);
                        if active_changed { ThemeLibrary::apply_active(window, cx); }
                    }
                    Ok(Err(error)) => view.theme_workshop.error = Some(error.to_string()),
                    Err(error) => view.theme_workshop.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn finish_theme_deletion(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_workshop.editors.remove(id);
        self.theme_workshop.preview_generation += 1;
        self.theme_workshop.preview_pending = false;
        self.theme_workshop.picker = None;
        if self.theme_workshop.selected == id {
            self.theme_workshop.selected.clear();
        }
        self.return_to_theme_gallery(window, cx);
        self.theme_workshop.feedback = Some(tr("themes.theme_deleted").into());
        cx.notify();
    }
    fn reset_workshop_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.theme_workshop.selected.clone();
        let Some(editor) = self.theme_workshop.editors.get(&key) else {
            return;
        };
        let document = editor.original.clone();
        let source = editor.wallpaper_source.clone();
        let mut reset = Editor::new(document, window, cx);
        reset.wallpaper_source = source;
        self.theme_workshop.editors.insert(key, reset);
        self.theme_workshop.error = None;
        self.theme_workshop.picker = None;
        self.preview_theme_now(window, cx);
        cx.notify();
    }
    pub(super) fn queue_theme_preview(&mut self, cx: &mut Context<Self>) {
        self.theme_workshop.feedback = None;
        if self.theme_workshop.page != Page::Editor || self.theme_workshop.preview_pending {
            return;
        }
        self.theme_workshop.preview_pending = true;
        self.theme_workshop.preview_generation += 1;
        let generation = self.theme_workshop.preview_generation;
        let sequence = self.modal.as_ref().map(|modal| modal.sequence);
        let timer = cx.background_executor().timer(Duration::from_millis(70));
        // Coalesce pointer events, but keep preview progressing during long drags.
        cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |view, cx| {
                if view.theme_workshop.preview_generation != generation {
                    return;
                }
                view.theme_workshop.preview_pending = false;
                if view.modal.as_ref().map(|modal| modal.sequence) != sequence
                    || !matches!(
                        view.modal.as_ref().map(|modal| &modal.content),
                        Some(ModalContent::ThemeWorkshop)
                    )
                {
                    return;
                }
                view.update_theme_preview(cx);
            });
        })
        .detach();
    }
    fn update_theme_preview(&mut self, cx: &mut Context<Self>) {
        if self.theme_workshop.page != Page::Editor { return; }
        let Some(editor) = self.theme_workshop.editors.get_mut(&self.theme_workshop.selected) else { return; };
        let document = parameters::preview_document(editor.document(cx), &editor.preview_document);
        if document.validate().is_ok() && editor.preview_document != document {
            editor.preview_document = document;
            cx.notify();
        }
    }
    fn preview_theme_now(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.update_theme_preview(cx);
    }

    fn select_workshop_preview(&mut self, preview: Preview, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_workshop.preview == preview { return; }
        self.theme_workshop.preview = preview;
        self.theme_workshop.preview_generation += 1;
        self.theme_workshop.preview_pending = false;
        self.preview_theme_now(window, cx);
        cx.notify();
    }
    fn save_workshop_theme(&mut self, activate: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) {
            return;
        }
        let selected = self.theme_workshop.selected.clone();
        let Some(editor) = self.theme_workshop.editors.get(&selected) else {
            return;
        };
        let mut document = editor.document(cx);
        let layout_changed = document.layout != editor.original.layout;
        if !layout_changed {
            document.layout = Layout::current(cx);
        }
        if let Err(error) = document.validate() {
            self.theme_workshop.error = Some(error);
            cx.notify();
            return;
        }
        let mut catalog = cx.global::<ThemeLibrary>().catalog.clone();
        if themes::builtin(&document.id).is_some_and(|mut base| {
            base.layout = document.layout;
            base != document
        }) {
            document.id = themes::new_id();
            if themes::builtin(&selected).is_some_and(|base| base.name == document.name) {
                document.name = format!("{} {}", document.name, tr("themes.copy"));
            }
        }
        if themes::builtin(&document.id).is_none() {
            if let Err(error) = catalog.put(document.clone()) {
                self.theme_workshop.error = Some(error);
                cx.notify();
                return;
            }
        }
        if activate { catalog.active = document.id.clone(); }
        let Some(path) = cx.global::<ThemeLibrary>().path.clone() else {
            self.theme_workshop.error =
                Some(tr("themes.configuration_directory_unavailable").into());
            cx.notify();
            return;
        };
        cx.global_mut::<ThemeLibrary>().pending = true;
        self.theme_workshop.error = None;
        let saved = catalog.clone();
        let source = editor.wallpaper_source.clone();
        let target = document.id.clone();
        let request = self.runtime.spawn_blocking(move || {
            crate::appearance::wallpaper::copy_theme(&path, &source, &target)?;
            themes::write_json(&path, &saved)
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                cx.global_mut::<ThemeLibrary>().pending = false;
                match result {
                    Ok(Ok(())) => {
                        let library = cx.global_mut::<ThemeLibrary>();
                        library.catalog = catalog;
                        library.load_error = None;
                        if activate && (layout_changed || cx.global::<AppearancePreferences>().save_error) {
                            AppearancePreferences::set_options(cx, |options| {
                                if layout_changed {
                                    options.panels = document.layout.widths;
                                    options.positions = document.layout.positions;
                                }
                            });
                        }
                        view.theme_workshop.editors.remove(&selected);
                        view.theme_workshop.selected = document.id.clone();
                        view.theme_workshop.editors.insert(
                            document.id.clone(),
                            Editor::new(document.clone(), window, cx),
                        );
                        // Apply only after the catalog write succeeds; draft palette selection
                        // never changes the window's light/dark preference.
                        if !activate {
                            view.theme_workshop.feedback = Some(tr("themes.saved_in_library").into());
                            cx.notify();
                            return;
                        }
                        ThemeLibrary::apply_active(window, cx);
                        if cx.global::<AppearancePreferences>().save_error {
                            view.theme_workshop.error=Some(tr("themes.theme_applied_but_the_layout_could_not_be_saved_retry_saving").into());
                            view.theme_workshop.feedback=None;
                        } else {
                            view.theme_workshop.feedback=Some(tr("themes.theme_saved_and_applied").into());
                        }
                    }
                    Ok(Err(error)) => view.theme_workshop.error = Some(error.to_string()),
                    Err(error) => view.theme_workshop.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn import_workshop_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) {
            return;
        }
        self.theme_workshop.io_pending = true;
        self.theme_workshop.operation += 1;
        let operation = self.theme_workshop.operation;
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("themes.import_json_theme").into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |view, cx| {
            let result: Result<Option<Document>, String> = async {
                let path = dialog
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?
                    .and_then(|paths| paths.into_iter().next());
                let Some(path) = path else {
                    return Ok(None);
                };
                runtime
                    .spawn_blocking(move || themes::import_document(&path))
                    .await
                    .map_err(|e| e.to_string())?
                    .map(Some)
                    .map_err(|e| e.to_string())
            }
            .await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.theme_workshop.operation != operation {
                    return;
                }
                view.theme_workshop.io_pending = false;
                if !matches!(
                    view.modal.as_ref().map(|modal| &modal.content),
                    Some(ModalContent::ThemeWorkshop)
                ) {
                    return;
                }
                match result {
                    Ok(Some(document)) => {
                        let id = document.id.clone();
                        view.theme_workshop.editors.insert(id.clone(), Editor::for_device(document, window, cx));
                        view.select_workshop_theme(id, window, cx);
                        view.theme_workshop.feedback =
                            Some(tr("themes.imported_apply_to_save").into());
                    }
                    Ok(None) => {}
                    Err(error) => view.theme_workshop.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn export_workshop_theme(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) {
            return;
        }
        let Some(editor) = self
            .theme_workshop
            .editors
            .get(&self.theme_workshop.selected)
        else {
            return;
        };
        let document = editor.document(cx);
        if let Err(error) = document.validate() {
            self.theme_workshop.error = Some(error);
            cx.notify();
            return;
        }
        let directory = dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let filename = format!(
            "{}.postline-theme.json",
            document
                .name
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                .take(48)
                .collect::<String>()
        );
        let dialog = cx.prompt_for_new_path(&directory, Some(&filename));
        let runtime = self.runtime.clone();
        self.theme_workshop.io_pending = true;
        self.theme_workshop.operation += 1;
        let operation = self.theme_workshop.operation;
        cx.spawn(async move |view, cx| {
            let result: Result<bool, String> = async {
                let Some(path) = dialog
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?
                else {
                    return Ok(false);
                };
                runtime
                    .spawn_blocking(move || themes::write_json(&path, &document))
                    .await
                    .map_err(|e| e.to_string())?
                    .map(|_| true)
                    .map_err(|e| e.to_string())
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                if view.theme_workshop.operation != operation {
                    return;
                }
                view.theme_workshop.io_pending = false;
                match result {
                    Ok(true) => {
                        view.theme_workshop.feedback = Some(tr("themes.theme_exported").into())
                    }
                    Ok(false) => {}
                    Err(error) => view.theme_workshop.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(super) fn theme_workshop_body(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let _perf = gpui::postline_perf::span("ui.theme_workshop");
        let colors = Theme::global(cx).colors;
        let busy = self.workshop_busy(cx);
        let state = &self.theme_workshop;
        if state.page == Page::Gallery {
            return self.theme_gallery_body(window, cx).into_any_element();
        }
        let Some(editor) = state.editors.get(&state.selected) else {
            return div().into_any_element();
        };
        let document = editor.document(cx);
        let validation = document.validate().err();
        let dirty = document != editor.original;
        let catalog = &cx.global::<ThemeLibrary>().catalog;
        let can_save_only = document.layout == editor.original.layout
            && (dirty || catalog.get(&state.selected).is_none())
            && (state.selected != catalog.active || themes::builtin(&state.selected).is_some());
        let available = studio_layout::available_width(window);
        let widths = state.studio_layout.widths(available);
        let rem = f32::from(window.rem_size());
        let properties_width = widths.center(available);
        let properties_gutter = rem * if widths.wide { 1.5 } else { 0.5 };
        let properties_content_width = (properties_width - properties_gutter).max(0.);
        let preview_width = if widths.wide { widths.preview } else { available };
        let preview_content_width = (preview_width - 1.5 * rem - 2.).max(0.);
        let wide = widths.wide;
        let show_navigation = wide && widths.navigation > 0.;
        let show_preview = wide && widths.preview > 0.;
        let sections = &Section::ALL;
        let motion_detail = state.motion_detail.unwrap_or(themes::MotionKind::Global);
        let has_colors = state.section.color_indices().next().is_some();
        let content = div()
            // Resolve percentage-width fields against the properties pane,
            // not against the intrinsic width of localized labels or input text.
            .w(px(properties_content_width))
            .min_w(px(properties_content_width))
            .flex()
            .flex_col()
            .gap_3()
            .when(!show_navigation, |content| content.child(controls::segmented_control(
                        "workshop-section",
                        sections.iter().map(|section| (section.label(), state.section == *section)),
                        cx,
                        |index, button| {
                            let section = sections[index];
                            button.disabled(busy).on_click(cx.listener(move |view, _, window, cx| {
                                view.select_workshop_section(section, window, cx);
                            }))
                        },
                    )))
            .child(
                div().flex().items_center().gap_2()
                    .child(div().w(px((properties_content_width - 48. - rem).max(0.))).flex_shrink_0().text_base().font_weight(gpui::FontWeight::SEMIBOLD).child(state.section.label()))
                    .child(controls::icon_action("reset-theme-section", tr("themes.reset_section"), ROTATE_LEFT)
                        .disabled(busy || !editor.section_changed(state.section, state.dark, &document))
                        .on_click(cx.listener(|view, _, window, cx| view.reset_workshop_section(window, cx)))),
            )
            .when(state.section == Section::Identity, |body| body
                .child(crate::ui::controls::Field::new(&editor.name).label(tr("themes.ux.name")).disabled(busy))
                .child(crate::ui::controls::Field::new(&editor.author).label(tr("themes.gallery.author")).disabled(busy))
                .child(crate::ui::controls::Field::new(&editor.description).label(tr("themes.gallery.description")).disabled(busy))
                .when(themes::builtin(&state.selected).is_some(), |body| body.child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.gallery.builtin_copy_hint"))))
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.gallery.metadata_help"))))
            .when(!matches!(state.section, Section::Identity | Section::Motion), |body| body
                .child(div().text_sm().text_color(colors.muted_foreground).child(tr(if has_colors { "themes.ux.palette_mode" } else { "themes.studio.preview_palette" })))
                .child(controls::segmented_control(
                    "workshop-mode",
                    [(tr("themes.light_palette"), !state.dark), (tr("themes.dark_palette"), state.dark)],
                    cx,
                    |index, button| button.disabled(busy).on_click(cx.listener(move |view, _, window, cx| {
                        view.theme_workshop.dark = index == 1;
                        view.theme_workshop.picker = None;
                        view.preview_theme_now(window, cx);
                        cx.notify();
                    })),
                )))
            .when(state.section == Section::Surfaces, |content| content.child(
                div().text_sm().text_color(colors.muted_foreground).child(tr("themes.surfaces_description"))
            ))
            .when(state.section == Section::Motion, |body| body
                .child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.motion.help")))
                .child(self.workshop_motion_presets(editor, busy, cx))
                .when(document.components.motion.has_group_adjustments(), |body| body.child(
                    div().text_xs().text_color(colors.muted_foreground).child(tr("themes.motion.group_adjustments"))))
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.motion.group_help")))
                .child(controls::segmented_control("workshop-motion-detail",
                        themes::MotionKind::ALL.map(|kind| (Metric::Motion(kind).label(), motion_detail == kind)), cx,
                        |index, button| button.disabled(busy).on_click(cx.listener(move |view, _, _, cx| {
                            view.theme_workshop.motion_detail = Some(themes::MotionKind::ALL[index]);
                            cx.notify();
                        }))))
                .when(!cx.global::<AppearancePreferences>().options.animate_modals, |body| body
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.motion.disabled_hint")))))
            .when(has_colors, |body| {
                body.child(controls::labelled_action("workshop-copy-palette", if state.dark {
                    tr("themes.copy_section_from_light")
                } else { tr("themes.copy_section_from_dark") })
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, window, cx| view.copy_workshop_section_colors(window, cx))))
            })
            .when(state.section == Section::Geometry, |body| {
                body.child(self.workshop_message_style(&document, busy, cx))
            })
            .children(state.section.groups().iter().copied().map(|group| {
                use parameters::Group;
                let color_indices = group.color_indices();
                div().w_full().min_w(px(0.)).flex().flex_col().flex_shrink_0().gap_3()
                    .when(state.section.groups().len() > 1 || state.section == Section::Layout, |block| {
                        block.child(div().border_b_1().border_color(colors.border).pb_1()
                            .text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(group.label()))
                    })
                    .when(matches!(group, Group::Effects | Group::Avatars), |block| {
                        block.child(self.workshop_geometry_switches(group, &document, busy, cx))
                    })
                    .children(editor.sliders.iter().filter_map(|(metric, slider)| {
                        (group.includes(*metric)
                            && (!matches!(metric, Metric::Motion(_)) || *metric == Metric::Motion(motion_detail)))
                            .then(|| self.workshop_metric(editor, *metric, slider, busy, cx))
                    }))
                    .when(color_indices.iter().any(|index| *index >= COLOR_KEYS.len()), |block| {
                        block.child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.inherit_colors")))
                    })
                    .children(color_indices.into_iter().map(|index| self.workshop_color(editor, index, busy, cx)))
            }))
            .when(state.section == Section::Layout, |body| {
                let positions = document.layout.positions;
                body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded(Theme::global(cx).radius)
                        .border_1()
                        .border_color(colors.border)
                        .bg(colors.sidebar)
                        .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(tr("layout.floating_title")))
                        .child(div().text_xs().text_color(colors.muted_foreground)
                            .child(tr("layout.floating_description")))
                        .child(
                            Button::new("edit-floating-elements")
                                .label(tr("layout.open_editor"))
                                .disabled(busy)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.start_layout_editor(window, cx);
                                })),
                        ),
                )
                .children(
                    [
                        ("nav-side", tr("themes.navigation"), positions.navigation),
                        ("members-side", tr("common.members"), positions.members),
                    ]
                    .map(|(id, label, side)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().child(label))
                            .child(controls::segmented_control(
                                id,
                                [
                                    (tr("themes.left"), side == Side::Left),
                                    (tr("themes.right"), side == Side::Right),
                                ],
                                cx,
                                |index, button| {
                                    button.disabled(busy).on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            if let Some(editor) = view
                                                .theme_workshop
                                                .editors
                                                .get_mut(&view.theme_workshop.selected)
                                            {
                                                let positions = &mut editor.draft.layout.positions;
                                                let side = if index == 0 {
                                                    Side::Left
                                                } else {
                                                    Side::Right
                                                };
                                                if id == "nav-side" {
                                                    positions.navigation = side;
                                                } else {
                                                    positions.members = side;
                                                }
                                            }
                                            view.queue_theme_preview(cx);
                                            cx.notify();
                                        },
                                    ))
                                },
                            ))
                    }),
                )
                .child(
                    div()
                        .text_sm()
                        .child(tr("themes.members_panel")),
                )
                .child(controls::segmented_control(
                    "members-visibility",
                    [
                        (tr("themes.auto"), positions.members_visible.is_none()),
                        (
                            tr("themes.show"),
                            positions.members_visible == Some(true),
                        ),
                        (
                            tr("themes.hide"),
                            positions.members_visible == Some(false),
                        ),
                    ],
                    cx,
                    |index, button| {
                        button
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(editor) = view
                                    .theme_workshop
                                    .editors
                                    .get_mut(&view.theme_workshop.selected)
                                {
                                    editor.draft.layout.positions.members_visible = match index {
                                        0 => None,
                                        1 => Some(true),
                                        _ => Some(false),
                                    };
                                }
                                view.queue_theme_preview(cx);
                                cx.notify();
                            }))
                    },
                ))
            });
        let navigation = div()
            .id("workshop-editor-navigation")
            .flex().flex_col().gap_1().min_w(px(0.)).flex_shrink_0()
            .overflow_y_scroll().w(px(widths.navigation)).h_full().pr_2()
            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.studio.navigation")))
            .children(sections.iter().copied().enumerate().map(|(index, section)| {
                let changed = editor.section_changed(section, state.dark, &document);
                let label = if changed { format!("{} ·", section.label()) } else { section.label().to_owned() };
                controls::navigation_row(("workshop-nav-section", index), label)
                    .selected(section == state.section).disabled(busy)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.select_workshop_section(section, window, cx);
                    }))
            }));
        let properties = div()
            .id(("workshop-editor", state.section as usize))
            .debug_selector(|| "workshop-editor".into())
            .min_w(px(0.))
            .min_h(px(0.))
            .flex().flex_col()
            .w(px(properties_width))
            .when(wide, |pane| pane.flex_shrink_0().h_full().px_2())
            .when(!wide, |pane| pane.flex_1())
            .child(div().text_xs().text_color(colors.muted_foreground).pb_2().child(tr("themes.studio.properties")))
            .child(div().id(("studio-properties-scroll", state.section as usize))
                .w(px((properties_width - if wide { rem } else { 0. }).max(0.)))
                .flex_1().min_w(px(0.)).min_h(px(0.))
                .flex().flex_col().overflow_x_hidden().overflow_y_scroll()
                .pr_2().child(content.flex_shrink_0()));
        let preview_style = state.preview.resolve(&editor.preview_document, &editor.original,
            cx.global::<ThemeLibrary>().effective_ref(), state.dark, Theme::global(cx).mode.is_dark(), Layout::current(cx));
        let preview_document = preview_style.document.as_ref();
        let preview_dark = preview_style.dark;
        let sample = match state.section {
            Section::Identity => div().flex().flex_col().gap_3()
                .child(self.theme_preview_card(preview_document, preview_dark, preview_content_width, cx)).into_any_element(),
            Section::Geometry => div().flex().flex_col().gap_3()
                .child(self.theme_preview_card(preview_document, preview_dark, preview_content_width, cx))
                .child(self.frame_preview(preview_document, preview_dark)).into_any_element(),
            Section::Surfaces | Section::Palette | Section::Typography => self.theme_preview_card(preview_document, preview_dark, preview_content_width, cx).into_any_element(),
            Section::Layout => div().flex().flex_col().gap_3()
                .child(self.theme_preview_card(preview_document, preview_dark, preview_content_width, cx))
                .child(self.theme_layout_preview(preview_document, preview_dark, window.viewport_size().width.into()))
                .into_any_element(),
            Section::Controls | Section::Menus | Section::Popovers => self.workbench_body(&preview_style, cx),
            Section::Motion => self.motion_preview(&preview_style, cx),
        };
        let preview = div()
            .id("workshop-preview-pane")
            .debug_selector(|| "workshop-preview-pane".into())
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(Theme::global(cx).radius)
            .border_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("themes.preview_pane")))
            .child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.ux.preview_help")))
            .child(controls::segmented_control(
                "workshop-preview-source",
                Preview::ALL.map(|(preview, key)| (tr(key), state.preview == preview)),
                cx,
                |index, button| {
                    button.disabled(busy).on_click(cx.listener(move |view, _, window, cx| {
                        view.select_workshop_preview(Preview::ALL[index].0, window, cx);
                    }))
                },
            ))
            .child(
                div()
                    .id(("workshop-preview-scroll", state.section as usize))
                    .w_full()
                    .min_w(px(0.))
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .overflow_x_hidden()
                    .overflow_y_scroll()
                    .child(
                        // A vertical scroll canvas must retain its natural height.
                        // Shrinking it creates overlapping samples instead of scroll overflow.
                        div()
                            .w(px(preview_content_width))
                            .min_w(px(preview_content_width))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .when(matches!(state.section, Section::Controls | Section::Menus | Section::Popovers | Section::Motion), |canvas| {
                                let radius = preview_style.radius();
                                canvas.rounded(radius)
                                    .bg(themes::surface_for(themes::Surface::Canvas, preview_document, preview_dark))
                                    .text_color(preview_style.color("text"))
                                    .p(px(8.).max(px(preview_scene::corner_inset(f32::from(radius)))))
                            })
                            .child(sample),
                    ),
            )
            .w(px(preview_width))
            .when(wide, |pane| pane.flex_shrink_0().h_full())
            .when(!wide, |pane| pane.flex_1());
        let body = div()
            .w(px(available)).h_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .when(!wide, |body| body.flex_col().gap_3())
            .when(!wide, |body| body.child(controls::segmented_control(
                "workshop-compact-pane",
                [
                    (tr("themes.studio.properties"), !state.compact_preview),
                    (tr("themes.preview_pane"), state.compact_preview),
                ],
                cx,
                |index, button| button.on_click(cx.listener(move |view, _, _, cx| {
                    view.theme_workshop.compact_preview = index == 1;
                    cx.notify();
                })),
            )))
            .children(show_navigation.then_some(navigation))
            .when(show_navigation, |body| body.child(self.studio_resize_grip(SidePane::Navigation, widths, cx)))
            .children((wide || !state.compact_preview).then_some(properties))
            .when(show_preview, |body| body.child(self.studio_resize_grip(SidePane::Preview, widths, cx)))
            .children((show_preview || (!wide && state.compact_preview)).then_some(preview));
        div()
            .debug_selector(|| "workshop-shell".into())
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().flex().flex_shrink_0().items_center().gap_2().min_w(px(0.))
                .child(controls::labelled_action("workshop-back-gallery", tr("common.back"))
                    .disabled(busy).on_click(cx.listener(|view, _, window, cx| view.return_to_theme_gallery(window, cx))))
                .child(div().flex_1().min_w(px(0.)).truncate().font_weight(gpui::FontWeight::SEMIBOLD).child(document.name.clone()))
                .when(dirty || cx.global::<ThemeLibrary>().catalog.get(&state.selected).is_none(), |row| row.child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.unsaved")))))
            .child(
                div()
                    .flex()
                    .flex_wrap().flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .child(
                        controls::labelled_action("theme-copy", tr("themes.create_copy"))
                            .disabled(busy || validation.is_some())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.clone_workshop_theme(window, cx)
                            })),
                    )
                    .child(
                        controls::icon_action("theme-delete", tr("themes.delete_theme"), TRASH)
                            .disabled(busy || themes::builtin(&state.selected).is_some())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.theme_workshop.delete_target =
                                    Some(view.theme_workshop.selected.clone());
                                cx.notify();
                            })),
                    )
                    .child(
                        controls::labelled_action("theme-export", tr("themes.export"))
                            .disabled(busy || validation.is_some())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.export_workshop_theme(window, cx)
                            })),
                    )
                    .when(wide, |row| row.children([
                        (SidePane::Navigation, state.studio_layout.navigation_hidden, "studio-toggle-navigation", tr("themes.studio.navigation")),
                        (SidePane::Preview, state.studio_layout.preview_hidden, "studio-toggle-preview", tr("themes.preview_pane")),
                    ].map(|(side, hidden, id, label)| {
                        controls::labelled_action(id, label)
                            .ghost().selected(!hidden)
                            .tooltip(tr(if hidden { "themes.studio.show_panel" } else { "themes.studio.hide_panel" }))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.theme_workshop.studio_layout.toggle(side);
                                cx.notify();
                            }))
                    })))
            )
            .when(
                state.delete_target.as_deref() == Some(state.selected.as_str()),
                |shell| {
                    shell.child(
                        div()
                            .id("theme-delete-confirmation")
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .p_2()
                            .border_1()
                            .border_color(colors.danger)
                            .child(div().flex_1().min_w(px(0.)).text_sm().child(
                                crate::locale::tf!("themes.confirm_delete", name = document.name),
                            ))
                            .child(
                                controls::labelled_action(
                                    "theme-delete-cancel",
                                    tr("common.cancel"),
                                )
                                .disabled(busy)
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.theme_workshop.delete_target = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                controls::labelled_action(
                                    "theme-delete-confirm",
                                    tr("common.delete_2"),
                                )
                                .danger()
                                .disabled(busy)
                                .on_click(cx.listener(
                                    |view, _, window, cx| view.delete_workshop_theme(window, cx),
                                )),
                            ),
                    )
                },
            )
            .child(div().w(px(available)).flex_1().min_h(px(0.)).child(body))
            .children(
                state
                    .error
                    .iter()
                    .chain(cx.global::<ThemeLibrary>().load_error.iter())
                    .chain(validation.iter())
                    .map(|error| {
                        div()
                            .text_sm()
                            .text_color(colors.danger)
                            .child(error.clone())
                    }),
            )
            .children(state.feedback.iter().map(|message| {
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(message.clone())
            }))
            .child(super::modals::settings_action_dock(cx)
                .child(controls::labelled_action("theme-reset", tr("common.reset")).ghost()
                    .disabled(busy || !dirty).on_click(cx.listener(|view, _, window, cx| view.reset_workshop_draft(window, cx))))
                .when(can_save_only, |dock| dock.child(controls::labelled_action("theme-save-only", tr("themes.save_in_library"))
                    .disabled(busy || validation.is_some()).on_click(cx.listener(|view, _, window, cx| view.save_workshop_theme(false, window, cx)))))
                .child(controls::labelled_action("theme-apply", if busy { tr("themes.saving") } else { tr("themes.save_and_apply") })
                    .primary().disabled(busy || validation.is_some()).on_click(cx.listener(|view, _, window, cx| view.save_workshop_theme(true, window, cx)))))
            .into_any_element()
    }
    fn frame_preview(&self, document: &Document, dark: bool) -> impl IntoElement {
        preview_scene::frame_samples(document, dark)
    }
    fn theme_preview_card(&self, document: &Document, dark: bool, width: f32, _cx: &gpui::App) -> impl IntoElement {
        preview_scene::workspace_scene(document, dark, width, 0.85)
    }

}
fn panel_label(panel: Panel) -> &'static str {
    match panel {
        Panel::Channels => tr("themes.channels"),
        Panel::Conversations => tr("themes.conversations"),
        Panel::Friends => tr("themes.friends_list"),
        Panel::Members => tr("common.members"),
    }
}

fn component_color_label(index: usize) -> String {
    let offset = if index < 8 { index % 4 } else { index - 8 };
    let label = match offset {
        0 => tr("themes.colors.background"),
        1 => tr("themes.colors.text"),
        2 => tr("themes.colors.hover"),
        3 => tr("themes.border"),
        4 => tr("themes.pressed"),
        5 => tr("themes.disabled_background"),
        _ => tr("themes.disabled_text"),
    };
    label.to_owned()
}

#[cfg(test)]
mod workshop_ux_tests {
    use super::*;
    #[test]
    fn editor_exposes_every_section() {
        assert_eq!(Section::ALL.len(), 10);
        assert!(Section::ALL.contains(&Section::Typography));
        assert!(Section::ALL.contains(&Section::Controls));
        assert!(Section::ALL.contains(&Section::Menus));
        assert!(Section::ALL.contains(&Section::Popovers));
        assert!(Section::ALL.contains(&Section::Motion));
    }
    #[test]
    fn sections_cover_all_color_inputs_exactly_once() {
        let mut indices: Vec<_> = Section::ALL.into_iter().flat_map(Section::color_indices).collect();
        indices.sort_unstable();
        assert_eq!(indices, (0..parameters::COLOR_COUNT).collect::<Vec<_>>());
        assert!(Section::Surfaces.color_indices().any(|index| COLOR_KEYS.get(index).is_some_and(|(key, _)| *key == "gradient")));
    }

    #[test]
    fn sections_cover_all_sliders_exactly_once() {
        for metric in parameters::editor_metrics() {
            assert_eq!(Section::ALL.iter().filter(|section| section.includes(metric)).count(), 1);
            let groups = Section::ALL.iter().flat_map(|section| section.groups().iter());
            assert_eq!(groups.filter(|group| group.includes(metric)).count(), 1);
        }
    }

    #[test]
    fn geometry_typography_and_motion_have_independent_reset_scopes() {
        assert!(Section::Geometry.includes(Metric::FrameRadius));
        assert!(Section::Geometry.includes(Metric::Frame(themes::FrameTarget::Navigation)));
        assert!(!Section::Geometry.includes(Metric::Font));
        assert!(Section::Typography.includes(Metric::Font));
        assert!(Section::Motion.includes(Metric::Popup(true, PopupMetric::Enter)));
        assert!(Section::Motion.includes(Metric::Popup(false, PopupMetric::Offset)));
        assert!(!Section::Menus.includes(Metric::Popup(true, PopupMetric::Enter)));
        assert!(Section::Menus.includes(Metric::Popup(true, PopupMetric::Radius)));
    }
}

#[cfg(test)]
mod isolated_preview_tests {
    use super::*;

    #[test]
    fn source_selection_is_local_and_preserves_device_layout() {
        let active = themes::paper();
        let original = themes::aero();
        let mut draft = original.clone();
        draft.geometry.radius = 24;
        draft.layout.positions.navigation = Side::Right;
        let device = Layout::default();
        let sample = Preview::Draft.resolve(&draft, &original, &active, true, false, device);
        assert_eq!(*sample.document, draft);
        assert!(sample.dark);
        let sample = Preview::Original.resolve(&draft, &original, &active, true, false, device);
        assert_eq!(*sample.document, original);
        assert!(sample.dark);
        let sample = Preview::Active.resolve(&draft, &original, &active, true, false, device);
        assert_eq!(sample.document.id, active.id);
        assert_eq!(sample.document.layout, device);
        assert!(!sample.dark);
        assert_eq!(active, themes::paper());
        assert_eq!(draft.layout.positions.navigation, Side::Right);
    }

    #[test]
    fn local_appearance_uses_its_own_palette_geometry_and_motion() {
        let mut draft = themes::aero();
        draft.geometry.radius = 23;
        draft.components.menu.radius = Some(17);
        draft.components.menu.dark.background = Some("#123456".into());
        draft.components.motion.set_percent(themes::MotionKind::Global, 150);
        let dark = themes::PreviewStyle::new(draft.clone(), true);
        let light = themes::PreviewStyle::new(draft.clone(), false);
        assert_eq!(dark.radius(), px(23.));
        assert_ne!(dark.color("background"), light.color("background"));
        let menu = crate::ui::popup::Style::for_preview(crate::ui::popup::Kind::Menu, &dark);
        assert_eq!(menu.radius, px(17.));
        assert_eq!(menu.background, themes::parse_hex("#123456").unwrap());
        assert_eq!(dark.duration(themes::MotionKind::Modals, 100), 150);
    }
}
