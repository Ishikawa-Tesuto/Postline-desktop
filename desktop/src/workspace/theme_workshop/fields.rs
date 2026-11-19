use super::*;
use gpui::Div;

impl Editor {
    pub(super) fn section_changed(&self, section: Section, dark: bool, document: &Document) -> bool {
        match section {
            Section::Geometry => document.geometry != self.original.geometry,
            Section::Layout => document.layout != self.original.layout,
            _ => self.sliders.iter().any(|(metric, _)| {
                section.includes(*metric) && metric.raw(document) != metric.raw(&self.original)
            }) || section.color_range().any(|index| {
                parameters::color_value(document, dark, index)
                    != parameters::color_value(&self.original, dark, index)
            }),
        }
    }
}

impl Workspace {
    pub(super) fn select_workshop_section(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_workshop.section = section;
        self.theme_workshop.picker = None;
        self.theme_workshop.bench.menu_open = section == Section::Menus;
        if let Some(editor) = self.theme_workshop.editors.get(&self.theme_workshop.selected) {
            editor.sync_sliders(section, window, cx);
        }
        cx.notify();
    }

    pub(super) fn reset_workshop_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) {
            return;
        }
        let state = &mut self.theme_workshop;
        let Some(editor) = state.editors.get_mut(&state.selected) else { return; };
        let section = state.section;
        match section {
            Section::Geometry => editor.draft.geometry.clone_from(&editor.original.geometry),
            Section::Layout => editor.draft.layout = editor.original.layout,
            _ => {
                for (metric, _) in &editor.sliders {
                    if section.includes(*metric) {
                        metric.set(&mut editor.draft, metric.raw(&editor.original));
                    }
                }
            }
        }
        for index in section.color_range() {
            let original = parameters::color_value(&editor.original, state.dark, index).to_owned();
            editor.color_input(state.dark, index).update(cx, |input, cx| {
                input.set_value(original, window, cx)
            });
        }
        editor.sync_sliders(section, window, cx);
        self.queue_theme_preview(cx);
        cx.notify();
    }

    pub(super) fn workshop_color(
        &self,
        editor: &Editor,
        index: usize,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let dark = self.theme_workshop.dark;
        let field = editor.color_input(dark, index);
        let value = field.read(cx).value();
        let raw = value.trim();
        let theme = Theme::global(cx);
        let colors = theme.colors;
        let radius = theme.radius;
        let label = COLOR_KEYS.get(index)
            .map_or_else(|| component_color_label(index - COLOR_KEYS.len()), |(_, key)| tr(key).to_owned());
        let parsed = themes::parse_hex(raw);
        let fallback = COLOR_KEYS.get(index).map_or(colors.popover, |(key, _)| {
            cx.global::<ThemeLibrary>().effective_ref().palette(dark).color(key)
        });
        let picker_open = self.theme_workshop.picker == Some(index);
        let dirty = raw != parameters::color_value(&editor.original, dark, index);
        div()
            .flex_1()
            .min_w(px(184.))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().child(label.clone()))
            .child(
                div().flex().items_center().gap_1()
                    .child(
                        Button::new(("theme-color", index))
                            .ghost()
                            .size(px(30.))
                            .p_1()
                            .tooltip(label)
                            .disabled(busy)
                            .selected(picker_open)
                            .child(div().size(px(22.)).rounded(radius).border_1()
                                .border_color(colors.border).bg(parsed.unwrap_or(fallback)))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let picker = &mut view.theme_workshop.picker;
                                *picker = (*picker != Some(index)).then_some(index);
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(Input::new(field).disabled(busy)))
                    .child(
                        controls::icon_action(("reset-color", index), tr("themes.reset_parameter"), ROTATE_LEFT)
                            .disabled(busy || !dirty)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let state = &view.theme_workshop;
                                if let Some(editor) = state.editors.get(&state.selected) {
                                    let original = parameters::color_value(&editor.original, dark, index).to_owned();
                                    editor.color_input(dark, index).update(cx, |input, cx| {
                                        input.set_value(original, window, cx)
                                    });
                                    view.queue_theme_preview(cx);
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .when(!parameters::valid_color(raw, index), |row| {
                row.child(div().text_xs().text_color(colors.danger).child("#RRGGBB"))
            })
            .when(picker_open, |row| row.child(self.workshop_spectrum(cx)))
    }

    pub(super) fn workshop_metric(
        &self,
        editor: &Editor,
        metric: Metric,
        slider: &Entity<SliderState>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let value = metric.value(&editor.draft);
        let dirty = metric.raw(&editor.draft) != metric.raw(&editor.original);
        let units = if matches!(metric, Metric::Popup(_, PopupMetric::Enter | PopupMetric::Exit)) {
            tr("units.milliseconds")
        } else {
            tr("units.pixels")
        };
        let slider_id = slider.entity_id();
        div().flex().flex_col().gap_1().min_w(px(0.))
            .child(
                div().flex().items_center().gap_2().text_sm()
                    .child(div().min_w(px(0.)).flex_1().child(metric.label()))
                    .child(format!("{} {units}", value as u16))
                    .child(
                        controls::icon_action(("reset-metric", slider_id), tr("themes.reset_parameter"), ROTATE_LEFT)
                            .disabled(busy || !dirty)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                let state = &mut view.theme_workshop;
                                if let Some(editor) = state.editors.get_mut(&state.selected) {
                                    metric.set(&mut editor.draft, metric.raw(&editor.original));
                                    editor.sync_sliders(state.section, window, cx);
                                    view.queue_theme_preview(cx);
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(Slider::new(slider).horizontal().disabled(busy))
    }
}
