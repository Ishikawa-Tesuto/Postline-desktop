//! Editing is local; only Apply writes the catalog. Preview never writes files.
mod picker;
mod workbench;
use super::{controls, modals::ModalContent, Workspace};
use crate::ui::controls::Button;
use crate::{
    appearance::{
        themes::{self, Document, Layout, Side, ThemeLibrary, COLOR_KEYS},
        AppearancePreferences, Panel,
    },
    locale::tr,
    server_icons::{COPY, ROTATE_LEFT, TRASH},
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
#[derive(Clone, Copy)]
enum Metric {
    Radius,
    LargeRadius,
    Presence,
    Font,
    Width(Panel),
    Popup(bool, PopupMetric),
    Control(ControlMetric),
}
#[derive(Clone, Copy)]
enum PopupMetric {
    Radius,
    Row,
    Padding,
    Enter,
    Exit,
    Offset,
}

#[derive(Clone, Copy)]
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
    picker: Option<usize>,
    delete_target: Option<String>,
    hue: f32,
    live: bool,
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
    Geometry,
    Layout,
    Components,
}
impl Editor {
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
        let colors = [false, true].map(|dark| {
            COLOR_KEYS
                .into_iter()
                .map(|(key, _)| make_input(document.palette(dark).get(key).to_owned(), window, cx))
                .collect()
        });
        let component_colors = [false, true].map(|dark| {
            [&document.components.menu, &document.components.popover]
                .into_iter()
                .flat_map(|style| {
                    let palette = if dark { &style.dark } else { &style.light };
                    palette
                        .values()
                        .into_iter()
                        .map(|value| value.clone().unwrap_or_default())
                })
                .chain(
                    (if dark {
                        &document.components.controls.dark
                    } else {
                        &document.components.controls.light
                    })
                    .values()
                    .into_iter()
                    .map(|value| value.clone().unwrap_or_default()),
                )
                .map(|value| make_input(value, window, cx))
                .collect()
        });
        let mut metrics = vec![
            Metric::Radius,
            Metric::LargeRadius,
            Metric::Presence,
            Metric::Font,
            Metric::Width(Panel::Channels),
            Metric::Width(Panel::Conversations),
            Metric::Width(Panel::Friends),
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
        let id = document.id.clone();
        let sliders = metrics
            .into_iter()
            .map(|metric| {
                let (min, max, value) = match metric {
                    Metric::Radius => (0., 24., document.geometry.radius as f32),
                    Metric::LargeRadius => (0., 32., document.geometry.large_radius as f32),
                    Metric::Presence => (0., 32., document.geometry.presence_radius as f32),
                    Metric::Font => (12., 22., document.geometry.font_size as f32),
                    Metric::Popup(menu, metric) => {
                        let style = if menu {
                            &document.components.menu
                        } else {
                            &document.components.popover
                        };
                        match metric {
                            PopupMetric::Radius => (
                                0.,
                                32.,
                                style.radius.unwrap_or(document.geometry.radius) as f32,
                            ),
                            PopupMetric::Row => (24., 48., style.row_height as f32),
                            PopupMetric::Padding => (0., 16., style.padding as f32),
                            PopupMetric::Enter => (0., 300., style.enter_ms as f32),
                            PopupMetric::Exit => (0., 300., style.exit_ms as f32),
                            PopupMetric::Offset => (0., 16., style.offset as f32),
                        }
                    }
                    Metric::Control(metric) => {
                        let style = &document.components.controls;
                        match metric {
                            ControlMetric::Radius => (
                                0.,
                                24.,
                                style.radius.unwrap_or(document.geometry.radius) as f32,
                            ),
                            ControlMetric::Height => (28., 44., style.height as f32),
                            ControlMetric::Row => (32., 52., style.row_height as f32),
                            ControlMetric::Padding => (0., 20., style.padding as f32),
                        }
                    }
                    Metric::Width(panel) => (
                        panel.min_width(),
                        panel.max_width(),
                        document.layout.widths.get(panel),
                    ),
                };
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
                            match metric {
                                Metric::Radius => editor.draft.geometry.radius = *value as u8,
                                Metric::LargeRadius => {
                                    editor.draft.geometry.large_radius = *value as u8
                                }
                                Metric::Presence => {
                                    editor.draft.geometry.presence_radius = *value as u8
                                }
                                Metric::Font => editor.draft.geometry.font_size = *value as u8,
                                Metric::Popup(menu, metric) => {
                                    let style = if menu {
                                        &mut editor.draft.components.menu
                                    } else {
                                        &mut editor.draft.components.popover
                                    };
                                    match metric {
                                        PopupMetric::Radius => style.radius = Some(*value as u8),
                                        PopupMetric::Row => style.row_height = *value as u8,
                                        PopupMetric::Padding => style.padding = *value as u8,
                                        PopupMetric::Enter => style.enter_ms = *value as u16,
                                        PopupMetric::Exit => style.exit_ms = *value as u16,
                                        PopupMetric::Offset => style.offset = *value as u8,
                                    }
                                }
                                Metric::Control(metric) => {
                                    let style = &mut editor.draft.components.controls;
                                    match metric {
                                        ControlMetric::Radius => style.radius = Some(*value as u8),
                                        ControlMetric::Height => style.height = *value as u8,
                                        ControlMetric::Row => style.row_height = *value as u8,
                                        ControlMetric::Padding => style.padding = *value as u8,
                                    }
                                }
                                Metric::Width(panel) => {
                                    editor.draft.layout.widths.set(panel, *value)
                                }
                            }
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
            for (index, (key, _)) in COLOR_KEYS.into_iter().enumerate() {
                document.palette_mut(dark).set(
                    key,
                    self.colors[dark as usize][index]
                        .read(cx)
                        .value()
                        .trim()
                        .to_string(),
                );
            }
        }
        for dark in [false, true] {
            for index in 0..15 {
                let raw = self.component_colors[dark as usize][index]
                    .read(cx)
                    .value()
                    .trim()
                    .to_owned();
                let value = (!raw.is_empty()).then_some(raw);
                if index < 8 {
                    let style = if index < 4 {
                        &mut document.components.menu
                    } else {
                        &mut document.components.popover
                    };
                    (if dark {
                        &mut style.dark
                    } else {
                        &mut style.light
                    })
                    .set(index % 4, value);
                } else {
                    let style = &mut document.components.controls;
                    (if dark {
                        &mut style.dark
                    } else {
                        &mut style.light
                    })
                    .set(index - 8, value);
                }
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
}
impl Workspace {
    pub(super) fn show_theme_workshop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_workbench(window, cx);
        if self.theme_workshop.selected.is_empty() {
            self.theme_workshop.dark = Theme::global(cx).mode.is_dark();
            let mut document = cx.global::<ThemeLibrary>().active();
            document.layout = Layout::current(cx);
            self.theme_workshop.selected = document.id.clone();
            self.theme_workshop
                .editors
                .insert(document.id.clone(), Editor::new(document, window, cx));
        }
        // Panel resizing is a device preference. Reopening a clean active draft
        // must capture the latest layout instead of restoring an old theme snapshot.
        let selected = self.theme_workshop.selected.clone();
        if selected == cx.global::<ThemeLibrary>().catalog.active {
            if let Some(editor) = self.theme_workshop.editors.get(&selected) {
                if editor.document(cx) == editor.original {
                    let mut document = editor.original.clone();
                    document.layout = Layout::current(cx);
                    self.theme_workshop
                        .editors
                        .insert(selected, Editor::new(document, window, cx));
                }
            }
        }
        self.theme_workshop.preview_generation += 1;
        self.theme_workshop.preview_pending = false;
        self.theme_workshop.live = true;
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
                    .insert(id.clone(), Editor::new(document, window, cx));
            }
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
        let was_active = cx.global::<ThemeLibrary>().catalog.active == id;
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
                        if was_active {
                            let fallback = themes::paper();
                            AppearancePreferences::set_options(cx, |options| {
                                options.panels = fallback.layout.widths;
                                options.positions = fallback.layout.positions;
                            });
                        }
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
                .or_insert_with(|| Editor::new(document, window, cx));
        }
        let open = matches!(
            self.modal.as_ref().map(|modal| &modal.content),
            Some(ModalContent::ThemeWorkshop)
        );
        if open && self.theme_workshop.live {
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
        if !self.theme_workshop.live || self.theme_workshop.preview_pending {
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
        if !self.theme_workshop.live {
            return;
        }
        let Some(editor) = self
            .theme_workshop
            .editors
            .get(&self.theme_workshop.selected)
        else {
            return;
        };
        let mut document = editor.document(cx);
        if document.name.is_empty() {
            document.name = editor.draft.name.clone();
        }
        if document.validate().is_err() {
            return;
        }
        let library = cx.global_mut::<ThemeLibrary>();
        library.preview = Some(document);
        library.preview_mode = Some(if self.theme_workshop.dark {
            gpui_component::ThemeMode::Dark
        } else {
            gpui_component::ThemeMode::Light
        });
        ThemeLibrary::apply(window, cx);
        cx.notify();
    }
    fn preview_theme_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_theme_preview(Some(window), cx);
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
        if let Err(error) = document.validate() {
            self.theme_workshop.error = Some(error);
            cx.notify();
            return;
        }
        let mut catalog = cx.global::<ThemeLibrary>().catalog.clone();
        if themes::builtin(&document.id).is_some_and(|base| base != document) {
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
                        AppearancePreferences::set_options(cx, |options| {
                            options.panels = document.layout.widths;
                            options.positions = document.layout.positions;
                        });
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
                        if open && view.theme_workshop.live {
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
                            .insert(document.id.clone(), Editor::new(document, window, cx));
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
        let tabs = div()
            .flex()
            .flex_col()
            .gap_1()
            .children(documents.into_iter().map(|document| {
                let id = document.id.clone();
                controls::navigation_row(SharedString::from(format!("theme-{id}")), document.name)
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
        let palette = document.palette(state.dark);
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
                            .flex_1()
                            .min_w(px(0.))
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
            ))
            .child(controls::segmented_control(
                "workshop-section",
                [
                    (tr("themes.colors"), state.section == Section::Palette),
                    (tr("themes.geometry"), state.section == Section::Geometry),
                    (tr("themes.colors.panels"), state.section == Section::Layout),
                    (tr("themes.components"), state.section == Section::Components),
                ],
                cx,
                |index, button| {
                    button
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.theme_workshop.section =
                                [Section::Palette, Section::Geometry, Section::Layout, Section::Components][index];
                            cx.notify();
                        }))
                },
            ))
            .when(state.section == Section::Palette, |body| {
                body.child(
                    div().flex().flex_wrap().gap_3().children(
                        COLOR_KEYS
                            .into_iter()
                            .enumerate()
                            .map(|(index, (key, label_key))| {
                                let field = &editor.colors[state.dark as usize][index];
                                let value = field.read(cx).value();
                                let valid = themes::parse_hex(value.trim());
                                div()
                                    .flex_1()
                                    .min_w(px(140.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(tr(label_key)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                Button::new(("theme-color", index))
                                                    .ghost()
                                                    .size(px(30.))
                                                    .p_1()
                                                    .disabled(busy)
                                                    .child(
                                                        div()
                                                            .size(px(22.))
                                                            .rounded(Theme::global(cx).radius)
                                                            .border_1()
                                                            .border_color(colors.border)
                                                            .bg(valid.unwrap_or_else(|| {
                                                                palette.color(key)
                                                            })),
                                                    )
                                                    .on_click(cx.listener(
                                                        move |view, _, _, cx| {
                                                            view.theme_workshop.picker =
                                                                if view.theme_workshop.picker
                                                                    == Some(index)
                                                                {
                                                                    None
                                                                } else {
                                                                    Some(index)
                                                                };
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.))
                                                    .child(Input::new(field).disabled(busy)),
                                            ),
                                    )
                                    .when(valid.is_none(), |row| {
                                        row.child(
                                            div()
                                                .text_xs()
                                                .text_color(colors.danger)
                                                .child("#RRGGBB"),
                                        )
                                    })
                                    .when(state.picker == Some(index), |row| {
                                        row.child(self.workshop_spectrum(cx))
                                    })
                            }),
                    ),
                )
            })
            .when(state.section != Section::Palette, |body| {
                body.children(
                    editor
                        .sliders
                        .iter()
                        .filter(|(metric, _)| {
                            matches!(
                                (state.section, metric),
                                (Section::Layout, Metric::Width(_)) | (Section::Components, Metric::Popup(_, _) | Metric::Control(_))
                                    | (
                                        Section::Geometry,
                                        Metric::Radius
                                            | Metric::LargeRadius
                                            | Metric::Presence
                                            | Metric::Font
                                    )
                            )
                        })
                        .map(|(metric, slider)| {
                            let (label, value) = match metric {
                                Metric::Radius => (
                                    tr("themes.corner_radius").to_owned(),
                                    document.geometry.radius as f32,
                                ),
                                Metric::LargeRadius => (
                                    tr("themes.large_corner_radius").to_owned(),
                                    document.geometry.large_radius as f32,
                                ),
                                Metric::Presence => (
                                    tr("themes.status_indicator_radius").to_owned(),
                                    document.geometry.presence_radius as f32,
                                ),
                                Metric::Font => (
                                    tr("themes.font_size").to_owned(),
                                    document.geometry.font_size as f32,
                                ),
                                Metric::Width(panel) => {
                                    (panel_label(*panel).to_owned(), document.layout.widths.get(*panel))
                                }
                                Metric::Control(metric) => {
                                    let style=&document.components.controls;
                                    let (label,value)=match metric {ControlMetric::Radius=>(tr("themes.radius"),style.radius.unwrap_or(document.geometry.radius) as f32),ControlMetric::Height=>(tr("themes.button_and_field_height"),style.height as f32),ControlMetric::Row=>(tr("themes.row_height"),style.row_height as f32),ControlMetric::Padding=>(tr("themes.button_padding"),style.padding as f32)};
                                    (format!("{} · {label}",tr("themes.controls")),value)
                                }
                                Metric::Popup(menu, metric) => {
                                    let style = if *menu { &document.components.menu } else { &document.components.popover };
                                    let (label, value) = match metric {
                                        PopupMetric::Radius => (tr("themes.radius"), style.radius.unwrap_or(document.geometry.radius) as f32),
                                        PopupMetric::Row => (tr("themes.row_height_2"), style.row_height as f32),
                                        PopupMetric::Padding => (tr("themes.padding"), style.padding as f32),
                                        PopupMetric::Enter => (tr("themes.enter_ms"), style.enter_ms as f32),
                                        PopupMetric::Exit => (tr("themes.exit_ms"), style.exit_ms as f32),
                                        PopupMetric::Offset => (tr("themes.animation_offset"), style.offset as f32),
                                    };
                                    (format!("{} · {label}", if *menu {tr("themes.menus")}else{tr("themes.popovers")}), value)
                                }
                            };
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .flex()
                                        .justify_between()
                                        .gap_2()
                                        .text_sm()
                                        .child(label)
                                        .child(format!("{} {}", value as u16, if matches!(metric, Metric::Popup(_, PopupMetric::Enter | PopupMetric::Exit)) {tr("units.milliseconds")}else{tr("units.pixels")})),
                                )
                                .child(Slider::new(slider).horizontal().disabled(busy))
                        }),
                )
            })
            .when(state.section == Section::Components, |body| {
                body.child(div().text_sm().text_color(colors.muted_foreground).child(tr("themes.menus_popovers_and_controls_have_independent_styles_empty_colors_inherit_th")))
                .child(controls::segmented_control("component-variant", [(tr("themes.light"), !state.dark), (tr("themes.dark"), state.dark)], cx, |index, button| button.on_click(cx.listener(move |view, _, _, cx| {
                    view.theme_workshop.dark = index == 1; view.theme_workshop.picker = None; view.queue_theme_preview(cx); cx.notify();
                }))))
                .child(div().flex().flex_wrap().gap_3().children((0..15).map(|index| {
                    let field = &editor.component_colors[state.dark as usize][index];
                    let value = field.read(cx).value();
                    let preview = themes::parse_hex(value.trim()).unwrap_or(colors.popover);
                    let name = component_color_label(index);
                    div().min_w(px(160.)).flex_1().flex().flex_col().gap_1()
                        .child(div().text_xs().child(name))
                        .child(div().flex().gap_2().items_center()
                            .child(Button::new(("component-color", index)).ghost().size(px(30.)).p_1().disabled(busy)
                                .child(div().size(px(22.)).rounded(Theme::global(cx).radius).bg(preview).border_1().border_color(colors.border))
                                .on_click(cx.listener(move |view, _, _, cx| { view.theme_workshop.picker = Some(COLOR_KEYS.len() + index); cx.notify(); })))
                            .child(div().flex_1().min_w(px(0.)).child(Input::new(field).disabled(busy))))
                })))
                .when_some(state.picker.filter(|index| *index >= COLOR_KEYS.len()), |body, _| body.child(self.workshop_spectrum(cx)))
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
                        (tr("themes.navigation"), positions.navigation, 0),
                        (tr("common.members"), positions.members, 1),
                        (tr("themes.friends_list"), positions.friends, 2),
                    ]
                    .map(|(label, side, target)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_sm().child(label))
                            .child(controls::segmented_control(
                                match target {
                                    0 => "nav-side",
                                    1 => "members-side",
                                    _ => "friends-side",
                                },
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
                                                match target {
                                                    0 => positions.navigation = side,
                                                    1 => positions.members = side,
                                                    _ => positions.friends = side,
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
        let wide = window.viewport_size().width >= px(1000.);
        let library = div()
            .id("workshop-library")
            .debug_selector(|| "workshop-library".into())
            .min_w(px(0.))
            .flex_shrink_0()
            .overflow_y_scroll()
            .child(tabs)
            .when(wide, |pane| pane.w(px(156.)).h_full())
            .when(!wide, |pane| pane.w_full().max_h(px(60.)));
        let editor = div()
            .id("workshop-editor")
            .debug_selector(|| "workshop-editor".into())
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_y_scroll()
            .pr_2()
            .child(content);
        let preview = div()
            .id("workshop-preview-pane")
            .debug_selector(|| "workshop-preview-pane".into())
            .min_w(px(0.))
            .min_h(px(0.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(Theme::global(cx).radius)
            .border_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .child(div().text_lg().child(tr("themes.preview_and_workbench")))
            .child(
                div()
                    .id("workshop-preview-scroll")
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
                            .child(self.theme_preview_card(&document, cx))
                            .child(self.workbench_body(cx)),
                    ),
            )
            .when(wide, |pane| pane.w(px(350.)).max_w(px(420.)).h_full())
            .when(!wide, |pane| pane.w_full().h(px(220.)));
        let body = div()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .gap_3()
            .when(!wide, |body| body.flex_col())
            .child(library)
            .child(editor)
            .child(preview);
        div()
            .debug_selector(|| "workshop-shell".into())
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        controls::icon_action("theme-copy", tr("themes.create_copy"), COPY)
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
                    )
                    .child(
                        controls::switch_row(
                            "theme-live",
                            tr("themes.live_preview"),
                            state.live,
                            cx,
                        )
                        .disabled(busy)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.theme_workshop.live = !view.theme_workshop.live;
                            if view.theme_workshop.live {
                                view.preview_theme_now(window, cx);
                            } else {
                                ThemeLibrary::end_preview(window, cx);
                            }
                            cx.notify();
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
    fn theme_preview_card(&self, document: &Document, _cx: &Context<Self>) -> impl IntoElement {
        let palette = document.palette(self.theme_workshop.dark);
        let radius = px(document.geometry.radius as f32);
        let avatar_radius = if document.geometry.round_avatars {
            px(18.)
        } else {
            px(0.)
        };
        div()
            .debug_selector(|| "workshop-preview".into())
            .w_full()
            .min_w(px(0.))
            .flex_shrink_0()
            .p_3()
            .rounded(px(document.geometry.large_radius as f32))
            .border_1()
            .border_color(palette.color("border"))
            .bg(gpui::linear_gradient(
                135.,
                gpui::linear_color_stop(palette.color("background"), 0.),
                gpui::linear_color_stop(palette.color("gradient"), 1.),
            ))
            .flex()
            .gap_3()
            .when(document.layout.positions.navigation == Side::Right, |row| {
                row.flex_row_reverse()
            })
            .child(
                div()
                    .w(px(42.))
                    .flex_shrink_0()
                    .rounded(radius)
                    .bg(palette.color("panel"))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .children(
                        ["accent", "highlight", "selection"]
                            .map(|key| div().h(px(12.)).rounded(radius).bg(palette.color(key))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .relative()
                                    .size(px(36.))
                                    .flex_shrink_0()
                                    .rounded(avatar_radius)
                                    .bg(palette.color("highlight"))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(palette.color("text"))
                                    .child("P")
                                    .child(
                                        div()
                                            .absolute()
                                            .left(px(1.))
                                            .bottom(px(1.))
                                            .size(px(11.))
                                            .rounded(
                                                px(document.geometry.presence_radius as f32)
                                                    .min(px(5.5)),
                                            )
                                            .border_1()
                                            .border_color(palette.color("background"))
                                            .bg(palette.color("online")),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_sm()
                                    .text_color(palette.color("text"))
                                    .child(tr("themes.message_preview")),
                            ),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(palette.color("muted"))
                            .child(tr("themes.this_is_how_messages_will_look")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_sm()
                                    .rounded(radius)
                                    .bg(palette.color("selection"))
                                    .text_color(palette.color("text"))
                                    .child(tr("themes.selected_text")),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_sm()
                                    .rounded(radius)
                                    .bg(palette.color("primary"))
                                    .text_color(palette.color("primaryText"))
                                    .child(tr("themes.button")),
                            ),
                    ),
            )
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
    format!(
        "{} · {label}",
        if index < 4 {
            tr("themes.menus")
        } else if index < 8 {
            tr("themes.popovers")
        } else {
            tr("themes.controls")
        }
    )
}
