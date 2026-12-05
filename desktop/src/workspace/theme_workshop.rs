//! Editing is local; only Apply writes the catalog. Preview never writes files.
mod picker;
mod workbench;
mod parameters;
mod fields;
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
    div, prelude::*, px, Context, Entity, IntoElement, PathPromptOptions, SharedString, Window,
};
use gpui_component::{
    button::ButtonVariants,
    input::{Input, InputEvent, InputState},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    Disableable, Selectable, Theme,
};
use std::{collections::HashMap, time::Duration};

struct Editor {
    original: Document,
    draft: Document,
    name: Entity<InputState>,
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
    selected: String,
    dark: bool,
    section: Section,
    advanced: bool,
    motion_detail: Option<themes::MotionKind>,
    picker: Option<usize>,
    delete_target: Option<String>,
    hue: f32,
    preview: Preview,
    compact_preview: bool,
    preview_pending: bool,
    preview_generation: u64,
    pub io_pending: bool,
    operation: u64,
    pub error: Option<String>,
    pub feedback: Option<String>,
    bench: workbench::Bench,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Section {
    #[default]
    Palette,
    Surfaces,
    Geometry,
    Frames,
    Layout,
    Controls,
    Menus,
    Popovers,
    Motion,
}

impl Section {
    const ALL: [Self; 9] = [
        Self::Palette, Self::Surfaces, Self::Geometry, Self::Frames, Self::Layout, Self::Controls, Self::Menus, Self::Popovers, Self::Motion,
    ];

    const BASIC: [Self; 4] = [Self::Palette, Self::Geometry, Self::Motion, Self::Layout];

    fn visible(advanced: bool) -> &'static [Self] {
        if advanced { &Self::ALL } else { &Self::BASIC }
    }

    fn label(self) -> &'static str {
        tr(match self {
            Self::Palette => "themes.colors",
            Self::Surfaces => "themes.surfaces",
            Self::Geometry => "themes.ux.shape_and_text",
            Self::Frames => "themes.component_frames",
            Self::Layout => "themes.ux.layout",
            Self::Controls => "themes.controls",
            Self::Menus => "themes.menus",
            Self::Popovers => "themes.popovers",
            Self::Motion => "themes.motion.section",
        })
    }

    fn includes(self, metric: Metric) -> bool {
        match metric {
            Metric::Radius | Metric::LargeRadius | Metric::MediaRadius | Metric::FrameRadius | Metric::Presence | Metric::Font => self == Self::Geometry,
            Metric::Width(_) => self == Self::Layout,
            Metric::Frame(_) => self == Self::Frames,
            Metric::Motion(_) => self == Self::Motion,
            Metric::Control(_) => self == Self::Controls,
            Metric::Surface(_) => self == Self::Surfaces,
            Metric::Popup(true, _) => self == Self::Menus,
            Metric::Popup(false, _) => self == Self::Popovers,
        }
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
        let color_inputs = |range: std::ops::Range<usize>, window: &mut Window, cx: &mut Context<Workspace>| {
            [false, true].map(|dark| {
                range.clone().map(|index| {
                    make_input(parameters::color_value(&document, dark, index).to_owned(), window, cx)
                }).collect()
            })
        };
        let colors = color_inputs(Section::Palette.color_range(), window, cx);
        let component_colors = color_inputs(COLOR_KEYS.len()..parameters::COLOR_COUNT, window, cx);
        let mut metrics = vec![
            Metric::Radius,
            Metric::LargeRadius,
            Metric::MediaRadius,
            Metric::FrameRadius,
            Metric::Presence,
            Metric::Font,
            Metric::Width(Panel::Channels),
            Metric::Width(Panel::Conversations),
            Metric::Width(Panel::Members),
        ];
        for menu in [true, false] {
            for metric in [
                PopupMetric::Radius,
                PopupMetric::Row,
                PopupMetric::Padding,
                PopupMetric::Enter,
                PopupMetric::Exit,
                PopupMetric::Offset,
            ] {
                if menu || !matches!(metric, PopupMetric::Row) {
                    metrics.push(Metric::Popup(menu, metric));
                }
            }
        }
        for metric in [
            ControlMetric::Radius,
            ControlMetric::Height,
            ControlMetric::Row,
            ControlMetric::Padding,
        ] {
            metrics.push(Metric::Control(metric));
        }
        for metric in [SurfaceMetric::CanvasAngle, SurfaceMetric::PanelAngle, SurfaceMetric::ToolbarAngle, SurfaceMetric::PanelLift, SurfaceMetric::ToolbarLift] {
            metrics.push(Metric::Surface(metric));
        }
        metrics.extend(themes::FrameTarget::ALL.map(Metric::Frame));
        metrics.extend(themes::MotionKind::ALL.map(Metric::Motion));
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
            original: document.clone(),
            draft: document,
            name,
            colors,
            component_colors,
            sliders,
        }
    }
    fn document(&self, cx: &gpui::App) -> Document {
        let mut document = self.draft.clone();
        document.name = self.name.read(cx).value().trim().to_string();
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
        self.ensure_workbench(window, cx);
        if self.theme_workshop.selected.is_empty() {
            self.theme_workshop.dark = Theme::global(cx).mode.is_dark();
            let document = cx.global::<ThemeLibrary>().active();
            self.theme_workshop.selected = document.id.clone();
            self.theme_workshop
                .editors
                .insert(document.id.clone(), Editor::for_device(document, window, cx));
        }
        let layout = Layout::current(cx);
        if let Some(editor) = self.theme_workshop.editors.get_mut(&self.theme_workshop.selected) {
            editor.rebase_device_layout(layout, window, cx);
        }
        self.theme_workshop.preview_generation += 1;
        self.theme_workshop.preview_pending = false;
        self.theme_workshop.preview = Preview::Draft;
        self.theme_workshop.compact_preview = false;
        self.theme_workshop.picker = None;
        self.theme_workshop.error = None;
        self.open_modal(ModalContent::ThemeWorkshop, window, cx);
        self.preview_theme_now(window, cx);
    }
    fn workshop_busy(&self, cx: &gpui::App) -> bool {
        self.theme_workshop.io_pending || cx.global::<ThemeLibrary>().pending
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
        document.id = themes::new_id();
        document.name = format!(
            "{} {}",
            document.name.chars().take(48).collect::<String>(),
            tr("themes.copy")
        );
        self.theme_workshop.delete_target = None;
        self.theme_workshop.selected = document.id.clone();
        self.theme_workshop
            .editors
            .insert(document.id.clone(), Editor::new(document, window, cx));
        self.preview_theme_now(window, cx);
        cx.notify();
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
        let request = self
            .runtime
            .spawn_blocking(move || themes::write_json(&path, &saved));
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                cx.global_mut::<ThemeLibrary>().pending = false;
                match result {
                    Ok(Ok(())) => {
                        cx.global_mut::<ThemeLibrary>().catalog = catalog;
                        view.finish_theme_deletion(&id, window, cx);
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
            let document = cx.global::<ThemeLibrary>().active();
            self.theme_workshop.selected = document.id.clone();
            self.theme_workshop
                .editors
                .entry(document.id.clone())
                .or_insert_with(|| Editor::for_device(document, window, cx));
        }
        let open = matches!(
            self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ThemeWorkshop)
        );
        if open && self.theme_workshop.preview != Preview::Active {
            self.preview_theme_now(window, cx);
        } else {
            ThemeLibrary::end_preview(window, cx);
        }
        self.theme_workshop.feedback = Some(tr("themes.theme_deleted").into());
        cx.notify();
    }
    fn reset_workshop_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.theme_workshop.selected.clone();
        let Some(editor) = self.theme_workshop.editors.get(&key) else {
            return;
        };
        let document = editor.original.clone();
        self.theme_workshop
            .editors
            .insert(key, Editor::new(document, window, cx));
        self.theme_workshop.error = None;
        self.theme_workshop.picker = None;
        self.preview_theme_now(window, cx);
        cx.notify();
    }
    pub(super) fn queue_theme_preview(&mut self, cx: &mut Context<Self>) {
        self.theme_workshop.feedback = None;
        if self.theme_workshop.preview != Preview::Draft || self.theme_workshop.preview_pending {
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
                // Theme observers update the workspace once per preview batch.
                view.update_theme_preview(None, cx);
            });
        })
        .detach();
    }
    fn update_theme_preview(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.theme_workshop.preview == Preview::Active {
            return;
        }
        let Some(editor) = self
            .theme_workshop
            .editors
            .get(&self.theme_workshop.selected)
        else {
            return;
        };
        let library = cx.global::<ThemeLibrary>();
        let document = if self.theme_workshop.preview == Preview::Original {
            editor.original.clone()
        } else {
            let fallback = library.preview.as_ref().filter(|doc| doc.id == editor.original.id)
                .unwrap_or(&editor.original);
            parameters::preview_document(editor.document(cx), fallback)
        };
        if document.validate().is_err() {
            return;
        }
        let mode = if self.theme_workshop.dark {
            gpui_component::ThemeMode::Dark
        } else {
            gpui_component::ThemeMode::Light
        };
        if library.preview.as_ref() == Some(&document) && library.preview_mode == Some(mode) {
            return;
        }
        let library = cx.global_mut::<ThemeLibrary>();
        library.preview = Some(document);
        library.preview_mode = Some(mode);
        ThemeLibrary::apply(window, cx);
        cx.notify();
    }
    fn preview_theme_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_theme_preview(Some(window), cx);
    }

    fn select_workshop_preview(&mut self, preview: Preview, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_workshop.preview == preview {
            return;
        }
        self.theme_workshop.preview = preview;
        self.theme_workshop.preview_generation += 1;
        self.theme_workshop.preview_pending = false;
        if preview == Preview::Active {
            ThemeLibrary::end_preview(window, cx);
        } else {
            self.preview_theme_now(window, cx);
        }
        cx.notify();
    }
    fn apply_workshop_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        catalog.active = document.id.clone();
        let Some(path) = cx.global::<ThemeLibrary>().path.clone() else {
            self.theme_workshop.error =
                Some(tr("themes.configuration_directory_unavailable").into());
            cx.notify();
            return;
        };
        cx.global_mut::<ThemeLibrary>().pending = true;
        self.theme_workshop.error = None;
        let saved = catalog.clone();
        let request = self
            .runtime
            .spawn_blocking(move || themes::write_json(&path, &saved));
        cx.spawn_in(window, async move |view, cx| {
            let result = request.await;
            let _ = view.update_in(cx, |view, window, cx| {
                cx.global_mut::<ThemeLibrary>().pending = false;
                match result {
                    Ok(Ok(())) => {
                        let library = cx.global_mut::<ThemeLibrary>();
                        library.catalog = catalog;
                        library.load_error = None;
                        if layout_changed || cx.global::<AppearancePreferences>().save_error {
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
                        let open = matches!(
                            view.modal.as_ref().map(|modal| &modal.content),
                            Some(ModalContent::ThemeWorkshop)
                        );
                        if open && view.theme_workshop.preview != Preview::Active {
                            view.preview_theme_now(window, cx);
                        } else {
                            ThemeLibrary::end_preview(window, cx);
                        }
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
                        view.theme_workshop.selected = document.id.clone();
                        view.theme_workshop
                            .editors
                            .insert(document.id.clone(), Editor::for_device(document, window, cx));
                        view.preview_theme_now(window, cx);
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
        let mut documents = vec![themes::paper(), themes::aero()];
        documents.extend(cx.global::<ThemeLibrary>().catalog.themes.clone());
        for (id, editor) in &state.editors {
            if !documents.iter().any(|doc| doc.id == *id) {
                documents.push(editor.draft.clone());
            }
        }
        let active_id = cx.global::<ThemeLibrary>().catalog.active.clone();
        let tabs = div()
            .flex()
            .flex_col()
            .gap_1()
            .children(documents.into_iter().map(|document| {
                let id = document.id.clone();
                let label = if id == active_id { format!("{} · {}", document.name, tr("themes.currently_active")) } else { document.name };
                controls::navigation_row(SharedString::from(format!("theme-{id}")), label)
                    .selected(id == state.selected)
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.select_workshop_theme(id.clone(), window, cx)
                    }))
            }));
        let Some(editor) = state.editors.get(&state.selected) else {
            return div().into_any_element();
        };
        let document = editor.document(cx);
        let validation = document.validate().err();
        let dirty = document != editor.original;
        let wide = window.viewport_size().width >= px(1100.);
        let sections = Section::visible(state.advanced);
        let motion_detail = state.motion_detail.unwrap_or(themes::MotionKind::Global);
        let color_indices: Vec<_> = if !state.advanced && state.section == Section::Palette {
            // Start with recognizable surfaces and text, not interaction-state tokens.
            [0, 1, 2, 7, 8, 9].to_vec()
        } else {
            state.section.color_range().collect()
        };
        let content = div()
            .flex()
            .flex_col()
            .min_w(px(0.))
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex_1().min_w(px(0.)).flex().flex_col().gap_1()
                            .child(div().text_sm().child(tr("themes.ux.name")))
                            .child(Input::new(&editor.name).disabled(busy)),
                    )
                    .when(dirty, |body| {
                        body.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(tr("themes.unsaved")),
                        )
                    }),
            )
            .when(state.section != Section::Motion, |body| body.child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.ux.palette_mode")))
            .child(controls::segmented_control(
                "workshop-mode",
                [
                    (tr("themes.light_palette"), !state.dark),
                    (tr("themes.dark_palette"), state.dark),
                ],
                cx,
                |index, button| {
                    button
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.theme_workshop.dark = index == 1;
                            view.theme_workshop.picker = None;
                            view.preview_theme_now(window, cx);
                            cx.notify();
                        }))
                },
            )))
            .child(
                div().flex().items_center().gap_2()
                    .child(div().flex_1().min_w(px(0.)).text_base().font_weight(gpui::FontWeight::SEMIBOLD).child(state.section.label()))
                    .when(state.advanced, |row| row.child(controls::icon_action("reset-theme-section", tr("themes.reset_section"), ROTATE_LEFT)
                        .disabled(busy || !editor.section_changed(state.section, state.dark, &document))
                        .on_click(cx.listener(|view, _, window, cx| view.reset_workshop_section(window, cx))))),
            )
            .when(!wide, |content| content.child(controls::segmented_control(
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
            .when(state.section == Section::Surfaces, |content| content.child(
                div().text_sm().text_color(colors.muted_foreground).child(tr("themes.surfaces_description"))
            ))
            .when(!state.advanced && state.section != Section::Motion, |body| body.child(
                div().text_sm().text_color(colors.muted_foreground).child(tr(match state.section {
                    Section::Geometry => "themes.ux.geometry_help",
                    Section::Layout => "themes.ux.layout_help",
                    _ => "themes.ux.color_help",
                }))
            ))
            .when(state.section == Section::Motion, |body| body
                .child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.motion.help")))
                .child(self.workshop_quick_metric(editor, Metric::Motion(themes::MotionKind::Global), busy, cx))
                .when(document.components.motion.has_group_adjustments(), |body| body.child(
                    div().text_xs().text_color(colors.muted_foreground).child(tr("themes.motion.group_adjustments"))))
                .when(state.advanced, |body| body
                    .child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.motion.advanced_help")))
                    .child(controls::segmented_control("workshop-motion-detail",
                        themes::MotionKind::ALL.map(|kind| (Metric::Motion(kind).label(), motion_detail == kind)), cx,
                        |index, button| button.disabled(busy).on_click(cx.listener(move |view, _, _, cx| {
                            view.theme_workshop.motion_detail = Some(themes::MotionKind::ALL[index]);
                            cx.notify();
                        })))))
                .when(!cx.global::<AppearancePreferences>().options.animate_modals, |body| body
                    .child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.motion.disabled_hint")))))
            .when(state.advanced, |body| body.children(editor.sliders.iter().filter_map(|(metric, slider)| {
                (state.section.includes(*metric)
                    && (state.section != Section::Motion || *metric == Metric::Motion(motion_detail)))
                    .then(|| self.workshop_metric(editor, *metric, slider, busy, cx))
            })))
            .when(!state.advanced && state.section == Section::Geometry, |body| {
                body.child(self.workshop_quick_metric(editor, Metric::Radius, busy, cx))
                    .child(self.workshop_quick_metric(editor, Metric::LargeRadius, busy, cx))
                    .child(self.workshop_quick_metric(editor, Metric::Font, busy, cx))
            })
            .when(state.section != Section::Palette && !state.section.color_range().is_empty(), |body| {
                body.child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.inherit_colors")))
            })
            .when(!state.section.color_range().is_empty(), |body| {
                body.when(state.advanced, |body| body.child(controls::labelled_action("workshop-copy-palette", if state.dark {
                    tr("themes.copy_section_from_light")
                } else { tr("themes.copy_section_from_dark") })
                    .disabled(busy)
                    .on_click(cx.listener(|view, _, window, cx| view.copy_workshop_section_colors(window, cx)))))
                .child(
                    div().flex().flex_col().gap_3().children(
                        color_indices.iter().copied().map(|index| self.workshop_color(editor, index, busy, cx)),
                    ),
                )
            })
            .when(state.section == Section::Geometry, |body| {
                body.children(
                    [
                        (
                            "workshop-avatars",
                            tr("themes.round_avatars"),
                            document.geometry.round_avatars,
                            0,
                        ),
                        (
                            "workshop-gloss",
                            tr("themes.glossy_panel_gradients"),
                            document.geometry.gloss,
                            1,
                        ),
                        (
                            "workshop-shadows",
                            tr("themes.component_shadows"),
                            document.geometry.shadows,
                            2,
                        ),
                    ]
                    .map(|(id, label, checked, index)| {
                        controls::switch_row(id, label, checked, cx)
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(editor) = view
                                    .theme_workshop
                                    .editors
                                    .get_mut(&view.theme_workshop.selected)
                                {
                                    match index {
                                        0 => editor.draft.geometry.round_avatars = !checked,
                                        1 => editor.draft.geometry.gloss = !checked,
                                        _ => editor.draft.geometry.shadows = !checked,
                                    }
                                }
                                view.queue_theme_preview(cx);
                                cx.notify();
                            }))
                    }),
                )
            })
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
            })
            .children(validation.iter().map(|error| {
                div()
                    .text_xs()
                    .text_color(colors.danger)
                    .child(error.clone())
            }));
        let library = div()
            .id("workshop-library")
            .debug_selector(|| "workshop-library".into())
            .flex().flex_col().gap_1()
            .min_w(px(0.))
            .flex_shrink_0()
            .when(wide, |pane| pane.child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.library_heading"))))
            .child(div().id("workshop-theme-list").min_h(px(0.)).overflow_y_scroll()
                .when(wide, |list| list.max_h(px(180.)))
                .when(!wide, |list| list.max_h(px(96.)))
                .child(tabs))
            .when(wide, |pane| pane.overflow_y_scroll())
            .when(wide, |pane| pane
                .child(div().h(px(1.)).my_2().bg(colors.border))
                .child(div().text_xs().text_color(colors.muted_foreground).child(tr("themes.editor_pane")))
                .children(sections.iter().copied().enumerate().map(|(index, section)| {
                    let changed = editor.section_changed(section, state.dark, &document);
                    let label = if changed { format!("{} ·", section.label()) } else { section.label().to_owned() };
                    controls::navigation_row(("workshop-nav-section", index), label)
                        .selected(section == state.section).disabled(busy)
                        .on_click(cx.listener(move |view, _, window, cx| view.select_workshop_section(section, window, cx)))
                }))
                .w(px(168.)).h_full())
            .when(!wide, |pane| pane.w_full().max_h(px(96.)));
        let editor = div()
            .id(("workshop-editor", state.section as usize))
            .debug_selector(|| "workshop-editor".into())
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_y_scroll()
            .pr_2()
            .child(content);
        let mut preview_document = cx.global::<ThemeLibrary>().effective();
        preview_document.layout = ThemeLibrary::layout(cx);
        let preview_dark = Theme::global(cx).mode.is_dark();
        let sample = match state.section {
            Section::Frames => self.frame_preview(&preview_document, preview_dark).into_any_element(),
            Section::Surfaces | Section::Palette | Section::Geometry => self.theme_preview_card(&preview_document, preview_dark, cx).into_any_element(),
            Section::Layout => div().flex().flex_col().gap_3()
                .child(self.theme_preview_card(&preview_document, preview_dark, cx))
                .child(self.theme_layout_preview(&preview_document, preview_dark, window.viewport_size().width.into()))
                .into_any_element(),
            Section::Controls | Section::Menus | Section::Popovers => self.workbench_body(cx),
            Section::Motion => self.motion_preview(cx),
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
            .when(state.advanced, |pane| pane.child(controls::segmented_control(
                "workshop-preview-source",
                Preview::ALL.map(|(preview, key)| (tr(key), state.preview == preview)),
                cx,
                |index, button| {
                    button.disabled(busy).on_click(cx.listener(move |view, _, window, cx| {
                        view.select_workshop_preview(Preview::ALL[index].0, window, cx);
                    }))
                },
            )))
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
                            .w_full()
                            .min_w(px(0.))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(sample),
                    ),
            )
            .when(wide, |pane| pane.flex_shrink_0().w(px(340.)).h_full())
            .when(!wide, |pane| pane.w_full().flex_1());
        let body = div()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .gap_3()
            .when(!wide, |body| body.flex_col())
            .child(library)
            .when(!wide, |body| body.child(controls::segmented_control(
                "workshop-compact-pane",
                [
                    (tr("themes.editor_pane"), !state.compact_preview),
                    (tr("themes.preview_pane"), state.compact_preview),
                ],
                cx,
                |index, button| button.on_click(cx.listener(move |view, _, _, cx| {
                    view.theme_workshop.compact_preview = index == 1;
                    cx.notify();
                })),
            )))
            .children((wide || !state.compact_preview).then_some(editor))
            .children((wide || state.compact_preview).then_some(preview));
        div()
            .debug_selector(|| "workshop-shell".into())
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_3()
            .child(controls::segmented_control(
                "workshop-complexity",
                [(tr("themes.ux.basic"), !state.advanced), (tr("themes.ux.advanced"), state.advanced)],
                cx,
                |index, button| button.disabled(busy).on_click(cx.listener(move |view, _, window, cx| {
                    view.theme_workshop.advanced = index == 1;
                    if !view.theme_workshop.advanced {
                        if !Section::BASIC.contains(&view.theme_workshop.section) {
                            view.select_workshop_section(Section::Palette, window, cx);
                        }
                        view.select_workshop_preview(Preview::Draft, window, cx);
                    }
                    view.theme_workshop.picker = None;
                    cx.notify();
                })),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        controls::labelled_action("theme-copy", tr("themes.create_copy"))
                            .disabled(busy)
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
                        controls::labelled_action("theme-import", tr("themes.import"))
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.import_workshop_theme(window, cx)
                            })),
                    )
                    .child(
                        controls::labelled_action("theme-export", tr("themes.export"))
                            .disabled(busy || validation.is_some())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.export_workshop_theme(window, cx)
                            })),
                    ),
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
            .child(div().flex_1().min_h(px(0.)).child(body))
            .children(
                state
                    .error
                    .iter()
                    .chain(cx.global::<ThemeLibrary>().load_error.iter())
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
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(
                        controls::icon_action(
                            "theme-reset",
                            tr("themes.reset_changes"),
                            ROTATE_LEFT,
                        )
                        .disabled(busy || !dirty)
                        .on_click(
                            cx.listener(|view, _, window, cx| {
                                view.reset_workshop_draft(window, cx)
                            }),
                        ),
                    )
                    .child(
                        controls::labelled_action(
                            "theme-close",
                            if self
                                .modal
                                .as_ref()
                                .is_some_and(|modal| modal.return_to_settings.is_some())
                            {
                                tr("common.back")
                            } else {
                                tr("common.close")
                            },
                        )
                        .on_click(cx.listener(|view, _, window, cx| view.close_modal(window, cx))),
                    )
                    .child(
                        controls::labelled_action(
                            "theme-apply",
                            if busy {
                                tr("themes.saving")
                            } else {
                                tr("themes.save_and_apply")
                            },
                        )
                        .primary()
                        .disabled(busy || validation.is_some())
                        .on_click(
                            cx.listener(|view, _, window, cx| {
                                view.apply_workshop_theme(window, cx)
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }
    fn frame_preview(&self, document: &Document, dark: bool) -> impl IntoElement {
        use themes::FrameTarget;
        let palette = document.palette(dark);
        div().flex().flex_col().gap_3().min_w(px(0.)).flex_shrink_0()
            .children(FrameTarget::ALL.map(|target| {
                let radius = px(f32::from(target.radius(document)));
                let example = match target {
                    FrameTarget::Navigation => tr("themes.ux.channel_general"),
                    FrameTarget::Members => "Alex · Postline",
                    FrameTarget::Dock => tr("themes.ux.channel_voice"),
                    FrameTarget::VoiceTile => "Alex",
                    FrameTarget::VoiceChat => tr("themes.ux.sample_message_one"),
                };
                div().flex().flex_col().gap_1().min_w(px(0.))
                    .child(div().text_sm().child(target.label()))
                    .child(div().min_h(px(56.)).w_full().rounded(radius).p_3().flex().items_center()
                        .border_1().border_color(palette.color("border"))
                        .text_color(palette.color("text"))
                        .bg(themes::surface_for(themes::Surface::Panel, document, dark)).child(example))
            }))
    }
    fn theme_preview_card(&self, document: &Document, dark: bool, cx: &gpui::App) -> impl IntoElement {
        let palette = document.palette(dark);
        let radius = px(f32::from(document.geometry.radius));
        let frame = px(f32::from(document.geometry.large_radius));
        let nav_radius = px(f32::from(themes::FrameTarget::Navigation.radius(document)));
        let text = palette.color("text");
        let muted = palette.color("muted");
        let message = |name: &'static str, key: &'static str| {
            div().flex().items_start().gap_2().min_w(px(0.))
                .child(super::people::portrait(name, px(30.), None, cx))
                .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap_1()
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
                    .child(div().text_size(px(f32::from(document.geometry.font_size))).child(tr(key))))
        };
        div().debug_selector(|| "workshop-preview".into()).w_full().min_w(px(0.)).flex_shrink_0()
            .flex().flex_col().rounded(frame).overflow_hidden().border_1().border_color(palette.color("border"))
            .text_color(text).bg(themes::surface_for(themes::Surface::Canvas, document, dark))
            .when(document.geometry.shadows, |card| card.shadow_lg())
            .child(div().px_3().py_2().rounded_tl(frame).rounded_tr(frame).bg(themes::surface_for(themes::Surface::Toolbar, document, dark))
                .border_b_1().border_color(palette.color("border")).text_sm().child("Postline"))
            .child(div().flex().min_w(px(0.)).min_h(px(230.))
                .when(document.layout.positions.navigation == Side::Right, |row| row.flex_row_reverse())
                .child(div().w(px(78.)).flex_shrink_0().rounded(nav_radius).p_2().flex().flex_col().gap_2()
                    .bg(themes::surface_for(themes::Surface::Panel, document, dark))
                    .child(div().text_xs().text_color(muted).child(tr("themes.channels")))
                    .child(div().px_1().py_1().rounded(radius).bg(palette.color("selection")).text_xs().child(tr("themes.ux.channel_general")))
                    .child(div().px_1().text_xs().text_color(muted).child(tr("themes.ux.channel_voice"))))
                .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap_3().p_2()
                    .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(tr("themes.ux.channel_general")))
                    .child(message("Alex", "themes.ux.sample_message_one"))
                    .child(message("Postline", "themes.ux.sample_message_two"))
                    .when(self.theme_workshop.advanced && self.theme_workshop.section == Section::Geometry, |column| {
                        column.child(div().flex().items_center().gap_2().min_w(px(0.)).px_2().py_3()
                            .rounded(px(f32::from(document.geometry.effective_media_radius())))
                            .border_1().border_color(palette.color("border"))
                            .bg(themes::surface_for(themes::Surface::Panel, document, dark))
                            .child(crate::server_icons::action_icon(crate::server_icons::IMAGE).size(px(24.)))
                            .child(div().min_w(px(0.)).truncate().text_xs().child(tr("themes.media_corner_radius"))))
                    })
                    .when(self.theme_workshop.advanced, |column| column.child(div().flex().flex_wrap().gap_2().children([
                        ("online", "common.online"), ("idle", "themes.colors.idle"),
                        ("dnd", "themes.colors.do_not_disturb"), ("offline", "common.offline"),
                    ].map(|(status, key)| div().flex().items_center().gap_1().text_xs()
                        .child(super::people::presence_indicator(status, px(8.), cx)).child(tr(key))))))
                    .child(div().text_xs().text_color(palette.color("accent")).child(tr("themes.ux.sample_link")))
                    .child(div().flex_1())
                    .child(div().px_2().py_2().rounded(radius).border_1().border_color(palette.color("border"))
                        .bg(palette.color("panel")).text_xs().text_color(muted).child(tr("themes.ux.message_placeholder")))))
            .child(div().px_3().py_2().flex().items_center().gap_2().justify_end().border_t_1().border_color(palette.color("border"))
                .child(div().flex_1().min_w(px(0.)).text_xs().text_color(muted).child(tr("themes.ux.button_example")))
                .child(div().px_3().py_1().rounded(px(f32::from(document.components.controls.radius.unwrap_or(document.geometry.radius))))
                    .bg(palette.color("primary")).text_color(palette.color("primaryText")).text_sm().child(tr("common.save"))))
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
    fn basic_mode_exposes_common_tasks_and_advanced_retains_all_sections() {
        assert_eq!(Section::visible(false).len(), 4);
        assert_eq!(Section::visible(true).len(), 9);
        assert!(Section::visible(false).iter().all(|section| Section::visible(true).contains(section)));
        assert!(!Workshop::default().advanced);
    }
}
