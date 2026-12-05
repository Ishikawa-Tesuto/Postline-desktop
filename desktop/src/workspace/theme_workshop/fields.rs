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

    pub(super) fn copy_workshop_section_colors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workshop_busy(cx) { return; }
        let state = &self.theme_workshop;
        let Some(editor) = state.editors.get(&state.selected) else { return; };
        let dark = state.dark;
        let values: Vec<_> = state.section.color_range().map(|index| {
            (editor.color_input(dark, index).clone(), editor.color_input(!dark, index).read(cx).value().to_string())
        }).collect();
        for (input, value) in values {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.theme_workshop.picker = None;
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
        let label = parameters::field_label(index);
        let parsed = themes::parse_hex(raw);
        let fallback = parameters::inherited_color(cx.global::<ThemeLibrary>().effective_ref(), dark, index, cx);
        let picker_open = self.theme_workshop.picker == Some(index);
        let dirty = raw != parameters::color_value(&editor.original, dark, index);
        div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().child(label.clone()))
            .child(
                div().flex().items_center().gap_1()
                    .child(
                        Button::new(("theme-color", index))
                            .ghost()
                            .when(self.theme_workshop.advanced, |button| button.size(px(30.)).p_1())
                            .tooltip(label.clone())
                            .disabled(busy)
                            .selected(picker_open)
                            .child(div().size(px(22.)).rounded(radius).border_1()
                                .border_color(colors.border).bg(parsed.unwrap_or(fallback)))
                            .when(!self.theme_workshop.advanced, |button| button.child(tr("themes.ux.choose_color")))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let picker = &mut view.theme_workshop.picker;
                                *picker = (*picker != Some(index)).then_some(index);
                                cx.notify();
                            })),
                    )
                    .when(self.theme_workshop.advanced, |row| row.child(div().flex_1().min_w(px(0.)).child(Input::new(field).disabled(busy))))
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
            .when(picker_open, |row| row
                .child(self.workshop_spectrum(cx))
                .when(!self.theme_workshop.advanced, |row| row.child(Input::new(field).disabled(busy))))
    }

    pub(super) fn workshop_quick_metric(
        &self,
        editor: &Editor,
        metric: Metric,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let (id, options) = match metric {
            Metric::Motion(themes::MotionKind::Global) => ("workshop-quick-motion", [
                ("themes.motion.fast", 75.), ("themes.motion.normal", 100.), ("themes.motion.smooth", 150.),
            ]),
            Metric::Font => ("workshop-quick-font", [
                ("themes.ux.small", 14.), ("themes.ux.medium", 16.), ("themes.ux.large", 20.),
            ]),
            Metric::LargeRadius => ("workshop-quick-large-radius", [
                ("themes.ux.square", 0.), ("themes.ux.soft", 8.), ("themes.ux.round", 20.),
            ]),
            _ => ("workshop-quick-radius", [
                ("themes.ux.square", 0.), ("themes.ux.soft", 8.), ("themes.ux.round", 20.),
            ]),
        };
        let value = metric.value(&editor.draft);
        let custom = !options.iter().any(|(_, preset)| *preset == value);
        let muted = Theme::global(cx).colors.muted_foreground;
        div().flex().flex_col().gap_1().min_w(px(0.))
            .child(div().text_sm().child(metric.label()))
            .child(controls::segmented_control(id, options.map(|(key, preset)| (tr(key), value == preset)), cx,
                |index, button| {
                    let preset = options[index].1;
                    button.disabled(busy).on_click(cx.listener(move |view, _, window, cx| {
                        let state = &mut view.theme_workshop;
                        if let Some(editor) = state.editors.get_mut(&state.selected) {
                            metric.set(&mut editor.draft, Some(preset));
                            if let Some((_, slider)) = editor.sliders.iter().find(|(kind, _)| *kind == metric) {
                                slider.update(cx, |slider, cx| slider.set_value(preset, window, cx));
                            }
                            view.queue_theme_preview(cx);
                            cx.notify();
                        }
                    }))
                }))
            .when(custom, |row| row.child(div().text_xs().text_color(muted).child(
                if matches!(metric, Metric::Motion(_)) {
                    crate::locale::tf!("themes.motion.custom_percent", value = value as u16)
                } else {
                    crate::locale::tf!("themes.ux.custom_value", value = value as u16)
                }
            )))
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
        let units = if matches!(metric, Metric::Motion(_) | Metric::Surface(SurfaceMetric::PanelLift | SurfaceMetric::ToolbarLift)) {
            "%"
        } else if matches!(metric, Metric::Surface(_)) {
            "°"
        } else if matches!(metric, Metric::Popup(_, PopupMetric::Enter | PopupMetric::Exit)) {
            tr("units.milliseconds")
        } else {
            tr("units.pixels")
        };
        let slider_id = slider.entity_id();
        div().flex().flex_col().gap_1().min_w(px(0.))
            .child(
                div().flex().items_center().gap_2().text_sm()
                    .child(div().min_w(px(0.)).flex_1().child(metric.label()))
                    .child(if metric.raw(&editor.draft).is_none() {
                        format!("{} {units} · {}", value as u16, tr("themes.inherited_value"))
                    } else { format!("{} {units}", value as u16) })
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
            .when(matches!(metric, Metric::Frame(_) | Metric::MediaRadius), |field| field.child(
                controls::labelled_action(("inherit-frame", slider_id), tr("themes.inherit_frame_radius"))
                    .disabled(busy || metric.raw(&editor.draft).is_none())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        let state = &mut view.theme_workshop;
                        if let Some(editor) = state.editors.get_mut(&state.selected) {
                            metric.set(&mut editor.draft, None);
                            editor.sync_sliders(state.section, window, cx);
                            view.queue_theme_preview(cx);
                            cx.notify();
                        }
                    }))
            ))
            .child(Slider::new(slider).horizontal().disabled(busy))
            .when(matches!(metric, Metric::Motion(_)), |field| {
                let Metric::Motion(kind) = metric else { return field; };
                use themes::MotionKind;
                let base: u64 = match kind {
                    MotionKind::Global | MotionKind::Media => 200,
                    MotionKind::Controls => 90,
                    MotionKind::Switches => 120,
                    MotionKind::Popups => editor.draft.components.menu.enter_ms.into(),
                    MotionKind::Modals => 165,
                    MotionKind::Panels => 180,
                    MotionKind::Tabs => 115,
                };
                let effective = editor.draft.components.motion.duration(kind, base);
                field.child(div().text_xs().text_color(Theme::global(cx).colors.muted_foreground)
                    .child(crate::locale::tf!("themes.motion.duration_example", base = base, effective = effective)))
            })
    }
}
