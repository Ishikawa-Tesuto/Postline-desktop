//! Editing is local; only Apply writes the catalog. Preview never writes files.
mod picker;
use super::{
    controls,
    modals::{entity_settings, ModalContent},
    Workspace,
};
use crate::{
    appearance::{
        themes::{self, Document, Layout, Side, ThemeLibrary, COLOR_KEYS},
        AppearancePreferences, Panel,
    },
    locale::tr,
    server_icons::{COPY, ROTATE_LEFT},
};
use gpui::{
    div, prelude::*, px, Context, Entity, IntoElement, PathPromptOptions, SharedString, Window,
};
use gpui_component::{
    button::{Button, ButtonVariants},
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
    sliders: Vec<(Metric, Entity<SliderState>)>,
}
#[derive(Clone, Copy)]
enum Metric {
    Radius,
    LargeRadius,
    Presence,
    Font,
    Width(Panel),
}
#[derive(Default)]
pub(super) struct Workshop {
    editors: HashMap<String, Editor>,
    selected: String,
    dark: bool,
    section: Section,
    picker: Option<usize>,
    hue: f32,
    live: bool,
    preview_pending: bool,
    preview_generation: u64,
    pub io_pending: bool,
    operation: u64,
    pub error: Option<String>,
    pub feedback: Option<String>,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Section {
    #[default]
    Palette,
    Geometry,
    Layout,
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
                .map(|(key, _, _)| {
                    make_input(document.palette(dark).get(key).to_owned(), window, cx)
                })
                .collect()
        });
        let metrics = [
            Metric::Radius,
            Metric::LargeRadius,
            Metric::Presence,
            Metric::Font,
            Metric::Width(Panel::Channels),
            Metric::Width(Panel::Conversations),
            Metric::Width(Panel::Friends),
            Metric::Width(Panel::Members),
        ];
        let id = document.id.clone();
        let sliders = metrics
            .into_iter()
            .map(|metric| {
                let (min, max, value) = match metric {
                    Metric::Radius => (0., 24., document.geometry.radius as f32),
                    Metric::LargeRadius => (0., 32., document.geometry.large_radius as f32),
                    Metric::Presence => (0., 32., document.geometry.presence_radius as f32),
                    Metric::Font => (12., 22., document.geometry.font_size as f32),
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
            sliders,
        }
    }
    fn document(&self, cx: &gpui::App) -> Document {
        let mut document = self.draft.clone();
        document.name = self.name.read(cx).value().trim().to_string();
        for dark in [false, true] {
            for (index, (key, _, _)) in COLOR_KEYS.into_iter().enumerate() {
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
        document
    }
}
impl Workspace {
    pub(super) fn show_theme_workshop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            tr("— копия", "— copy")
        );
        self.theme_workshop.selected = document.id.clone();
        self.theme_workshop
            .editors
            .insert(document.id.clone(), Editor::new(document, window, cx));
        self.preview_theme_now(window, cx);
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
                document.name = format!("{} {}", document.name, tr("— копия", "— copy"));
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
            self.theme_workshop.error = Some(
                tr(
                    "Не найден каталог настроек",
                    "Configuration directory unavailable",
                )
                .into(),
            );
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
                            view.theme_workshop.error=Some(tr("Тема применена, но раскладку не удалось сохранить. Повторите сохранение.","Theme applied, but the layout could not be saved. Retry saving.").into());
                            view.theme_workshop.feedback=None;
                        } else {
                            view.theme_workshop.feedback=Some(tr("Тема сохранена и применена","Theme saved and applied").into());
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
            prompt: Some(tr("Импортировать тему JSON", "Import JSON theme").into()),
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
                        view.theme_workshop.feedback = Some(
                            tr(
                                "Импортировано. Примените, чтобы сохранить",
                                "Imported. Apply to save",
                            )
                            .into(),
                        );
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
                        view.theme_workshop.feedback =
                            Some(tr("Тема экспортирована", "Theme exported").into())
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
                                .child(tr("Не сохранено", "Unsaved")),
                        )
                    }),
            )
            .child(self.theme_preview_card(&document, cx))
            .child(controls::segmented_control(
                "workshop-mode",
                [
                    (tr("Светлая палитра", "Light palette"), !state.dark),
                    (tr("Тёмная палитра", "Dark palette"), state.dark),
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
                    (tr("Цвета", "Colors"), state.section == Section::Palette),
                    (tr("Формы", "Geometry"), state.section == Section::Geometry),
                    (tr("Панели", "Panels"), state.section == Section::Layout),
                ],
                cx,
                |index, button| {
                    button
                        .disabled(busy)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.theme_workshop.section =
                                [Section::Palette, Section::Geometry, Section::Layout][index];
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
                            .map(|(index, (key, ru, en))| {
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
                                            .child(tr(ru, en)),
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
                                (Section::Layout, Metric::Width(_))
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
                                    tr("Скругление элементов", "Corner radius"),
                                    document.geometry.radius as f32,
                                ),
                                Metric::LargeRadius => (
                                    tr("Скругление окон", "Large corner radius"),
                                    document.geometry.large_radius as f32,
                                ),
                                Metric::Presence => (
                                    tr("Форма индикатора статуса", "Status indicator radius"),
                                    document.geometry.presence_radius as f32,
                                ),
                                Metric::Font => (
                                    tr("Размер текста", "Font size"),
                                    document.geometry.font_size as f32,
                                ),
                                Metric::Width(panel) => {
                                    (panel_label(*panel), document.layout.widths.get(*panel))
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
                                        .child(format!("{} px", value as u16)),
                                )
                                .child(Slider::new(slider).horizontal().disabled(busy))
                        }),
                )
            })
            .when(state.section == Section::Geometry, |body| {
                body.children(
                    [
                        (
                            "workshop-avatars",
                            tr("Круглые аватары", "Round avatars"),
                            document.geometry.round_avatars,
                            0,
                        ),
                        (
                            "workshop-gloss",
                            tr("Глянец и градиенты панелей", "Glossy panel gradients"),
                            document.geometry.gloss,
                            1,
                        ),
                        (
                            "workshop-shadows",
                            tr("Тени компонентов", "Component shadows"),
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
                body.children(
                    [
                        (tr("Навигация", "Navigation"), positions.navigation, 0),
                        (tr("Участники", "Members"), positions.members, 1),
                        (tr("Список друзей", "Friends list"), positions.friends, 2),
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
                                    (tr("Слева", "Left"), side == Side::Left),
                                    (tr("Справа", "Right"), side == Side::Right),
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
                        .child(tr("Панель участников", "Members panel")),
                )
                .child(controls::segmented_control(
                    "members-visibility",
                    [
                        (tr("Авто", "Auto"), positions.members_visible.is_none()),
                        (
                            tr("Показать", "Show"),
                            positions.members_visible == Some(true),
                        ),
                        (
                            tr("Скрыть", "Hide"),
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
        let body = if window.viewport_size().width < px(720.) {
            div()
                .size_full()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .id("workshop-narrow-library")
                        .max_h(px(88.))
                        .overflow_y_scroll()
                        .child(tabs),
                )
                .child(
                    div()
                        .id("workshop-narrow-body")
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .child(content),
                )
                .into_any_element()
        } else {
            entity_settings(Some(tabs), content, cx).into_any_element()
        };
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
                        controls::icon_action(
                            "theme-copy",
                            tr("Создать копию", "Create copy"),
                            COPY,
                        )
                        .disabled(busy)
                        .on_click(
                            cx.listener(|view, _, window, cx| {
                                view.clone_workshop_theme(window, cx)
                            }),
                        ),
                    )
                    .child(
                        controls::labelled_action("theme-import", tr("Импорт", "Import"))
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.import_workshop_theme(window, cx)
                            })),
                    )
                    .child(
                        controls::labelled_action("theme-export", tr("Экспорт", "Export"))
                            .disabled(busy || validation.is_some())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.export_workshop_theme(window, cx)
                            })),
                    )
                    .child(
                        controls::switch_row(
                            "theme-live",
                            tr("Живой предпросмотр", "Live preview"),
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
                            tr("Сбросить изменения", "Reset changes"),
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
                        controls::labelled_action("theme-close", tr("Закрыть", "Close")).on_click(
                            cx.listener(|view, _, window, cx| view.close_modal(window, cx)),
                        ),
                    )
                    .child(
                        controls::labelled_action(
                            "theme-apply",
                            if busy {
                                tr("Сохранение…", "Saving…")
                            } else {
                                tr("Сохранить и применить", "Save and apply")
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
            .min_w(px(0.))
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
                                    .child(tr("Пример сообщения", "Message preview")),
                            ),
                    )
                    .child(div().text_sm().text_color(palette.color("muted")).child(tr(
                        "Так будут выглядеть сообщения.",
                        "This is how messages will look.",
                    )))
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
                                    .child(tr("Выделенный текст", "Selected text")),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_sm()
                                    .rounded(radius)
                                    .bg(palette.color("primary"))
                                    .text_color(palette.color("primaryText"))
                                    .child(tr("Кнопка", "Button")),
                            ),
                    ),
            )
    }
}
fn panel_label(panel: Panel) -> &'static str {
    match panel {
        Panel::Channels => tr("Каналы", "Channels"),
        Panel::Conversations => tr("Переписки", "Conversations"),
        Panel::Friends => tr("Список друзей", "Friends list"),
        Panel::Members => tr("Участники", "Members"),
    }
}
