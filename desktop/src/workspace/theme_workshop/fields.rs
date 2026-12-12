use super::*;
use gpui::Div;

impl Editor {
    pub(super) fn section_changed(&self, section: Section, dark: bool, document: &Document) -> bool {
        let original = &self.original;
        let extra = match section {
            Section::Identity => document.name != original.name || document.author != original.author || document.description != original.description,
            Section::Geometry => document.geometry.round_avatars != original.geometry.round_avatars
                || document.geometry.design != original.geometry.design
                || document.geometry.message_style != original.geometry.message_style,
            Section::Surfaces => document.geometry.gloss != original.geometry.gloss || document.geometry.shadows != original.geometry.shadows,
            Section::Layout => document.layout != original.layout,
            _ => false,
        };
        extra || self.sliders.iter().any(|(metric, _)| {
            section.includes(*metric) && metric.raw(document) != metric.raw(original)
        }) || section.color_indices().any(|index| {
            parameters::color_value(document, dark, index)
                != parameters::color_value(original, dark, index)
        })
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
            Section::Identity => {
                for (field, original) in [(&editor.name, &editor.original.name), (&editor.author, &editor.original.author), (&editor.description, &editor.original.description)] {
                    field.update(cx, |input, cx| input.set_value(original.clone(), window, cx));
                }
            }
            Section::Geometry => {
                editor.draft.geometry.round_avatars = editor.original.geometry.round_avatars;
                editor.draft.geometry.message_style = editor.original.geometry.message_style;
                editor.draft.geometry.design = editor.original.geometry.design;
            }
            Section::Surfaces => {
                editor.draft.geometry.gloss = editor.original.geometry.gloss;
                editor.draft.geometry.shadows = editor.original.geometry.shadows;
            }
            Section::Layout => editor.draft.layout = editor.original.layout,
            _ => {}
        }
        for (metric, _) in &editor.sliders {
            if section.includes(*metric) {
                metric.set(&mut editor.draft, metric.raw(&editor.original));
            }
        }
        for index in section.color_indices() {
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
        let values: Vec<_> = state.section.color_indices().map(|index| {
            (editor.color_input(dark, index).clone(), editor.color_input(!dark, index).read(cx).value().to_string())
        }).collect();
        for (input, value) in values {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.theme_workshop.picker = None;
        self.queue_theme_preview(cx);
        cx.notify();
    }

    pub(super) fn workshop_message_style(
        &self, document: &Document, busy: bool, cx: &mut Context<Self>,
    ) -> Div {
        use themes::MessageStyle;
        div().flex().flex_col().gap_1()
            .child(div().text_sm().child(tr("themes.design.title")))
            .child(div().flex().flex_wrap().gap_1().children(themes::ConversationDesign::ALL.into_iter().enumerate().map(|(index, design)| {
                Button::new(("design", index)).ghost().label(design.label())
                    .selected(document.geometry.design == design).disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.workshop_busy(cx) { return; }
                        if let Some(editor) = view.theme_workshop.editors.get_mut(&view.theme_workshop.selected) {
                            if editor.draft.geometry.design == design { return; }
                            editor.draft.geometry.design = design;
                            editor.draft.geometry.message_style = design.default_message_style();
                            view.queue_theme_preview(cx);
                            cx.notify();
                        }
                    }))
            })))
            .child(div().text_xs().text_color(Theme::global(cx).colors.muted_foreground).child(tr("themes.design.hint")))
            .child(div().text_sm().mt_2().child(tr("themes.message_style")))
            .child(div().flex().gap_2().children([
                (MessageStyle::Inline, tr("themes.design.inline")),
                (MessageStyle::Bubbles, tr("themes.design.bubbles")),
            ].map(|(style, label)| {
                Button::new(label)
                    .ghost().label(label)
                    .selected(document.geometry.message_style == style)
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.workshop_busy(cx) { return; }
                        if let Some(editor) = view.theme_workshop.editors.get_mut(&view.theme_workshop.selected) {
                            editor.draft.geometry.message_style = style;
                            view.queue_theme_preview(cx);
                            cx.notify();
                        }
                    }))
            })))
    }

    pub(super) fn workshop_geometry_switches(
        &self, group: parameters::Group, document: &Document, busy: bool, cx: &mut Context<Self>,
    ) -> Div {
        use parameters::Group;
        let switches: Vec<(&'static str, &'static str, bool, u8)> = match group {
            Group::Avatars => vec![("workshop-avatars", tr("themes.round_avatars"), document.geometry.round_avatars, 0)],
            Group::Effects => vec![
                ("workshop-gloss", tr("themes.glossy_panel_gradients"), document.geometry.gloss, 1),
                ("workshop-shadows", tr("themes.component_shadows"), document.geometry.shadows, 2),
            ],
            _ => Vec::new(),
        };
        div().flex().flex_col().gap_2().children(switches.into_iter().map(|(id, label, checked, index)| {
            controls::switch_row(id, label, checked, cx)
                .disabled(busy)
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(editor) = view.theme_workshop.editors.get_mut(&view.theme_workshop.selected) {
                        match index {
                            0 => editor.draft.geometry.round_avatars = !checked,
                            1 => editor.draft.geometry.gloss = !checked,
                            _ => editor.draft.geometry.shadows = !checked,
                        }
                    }
                    view.queue_theme_preview(cx);
                    cx.notify();
                }))
        }))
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
        let fallback = parameters::inherited_color(&editor.preview_document, dark, index);
        let picker_open = self.theme_workshop.picker == Some(index);
        let dirty = raw != parameters::color_value(&editor.original, dark, index);
        div()
            .w_full().flex_shrink_0()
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
                            .size(px(30.)).p_1()
                            .tooltip(label.clone())
                            .disabled(busy)
                            .selected(picker_open)
                            .child(div().size(px(22.)).rounded(radius).border_1()
                                .border_color(colors.border).bg(parsed.unwrap_or(fallback)))
                            .on_click(cx.listener(move |view, event, _, cx| {
                                let state = &mut view.theme_workshop;
                                state.picker = (state.picker != Some(index)).then_some(index);
                                state.picker_position = state.picker.map(|_| super::controls::menu_position(event));
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(Input::new(field).w_full().disabled(busy)))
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

    }

    pub(super) fn workshop_motion_presets(
        &self,
        editor: &Editor,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let metric = Metric::Motion(themes::MotionKind::Global);
        let id = "workshop-quick-motion";
        let options = [
            ("themes.motion.fast", 75.), ("themes.motion.normal", 100.), ("themes.motion.smooth", 150.),
        ];
        let value = metric.value(&editor.draft);
        let custom = !options.iter().any(|(_, preset)| *preset == value);
        let muted = Theme::global(cx).colors.muted_foreground;
        div().w_full().flex_shrink_0().flex().flex_col().gap_1().min_w(px(0.))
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
                crate::locale::tf!("themes.motion.custom_percent", value = value as u16)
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
        div().w_full().flex_shrink_0().flex().flex_col().gap_1().min_w(px(0.))
            .child(
                div().flex().flex_wrap().items_center().gap_2().text_sm()
                    .child(div().min_w(px(160.)).max_w_full().flex_1().child(metric.label()))
                    .child(div().max_w_full().child(if metric.raw(&editor.draft).is_none() {
                        format!("{} {units} · {}", value as u16, tr("themes.inherited_value"))
                    } else { format!("{} {units}", value as u16) }))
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
            // gpui-component 0.5.1 centers a 1-rem thumb over the end of
            // the track with a fixed -8 px offset. Reserve room on both sides
            // inside the scroll mask, without changing its drag/value mapping.
            .child(
                div().w_full().min_w(px(0.)).flex_shrink_0()
                    .px_4()
                    .child(Slider::new(slider).horizontal().w_full().disabled(busy)),
            )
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
