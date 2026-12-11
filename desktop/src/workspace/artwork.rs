use crate::locale::tr;
use std::{io::Cursor, path::Path, sync::Arc};

use anyhow::{ensure, Context as _};
use gpui::prelude::*;
use gpui::{
    canvas, div, img, point, px, rgba, AppContext, Context, Entity, MouseButton, MouseDownEvent,
    MouseMoveEvent, PathBuilder, PathPromptOptions, Pixels, Point, RenderImage, Window,
};
use gpui_component::{
    button::ButtonVariants,
    slider::{Slider, SliderEvent, SliderState},
    Disableable, Theme,
};
use image::{
    codecs::gif::{GifDecoder, GifEncoder, Repeat}, imageops::FilterType,
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits,
};

use super::{modals::ModalContent, Workspace};

const SERVER_BANNER_DIMENSIONS: (u32, u32) = (960, 540);
pub(super) const SERVER_BANNER_ASPECT_RATIO: f32 =
    SERVER_BANNER_DIMENSIONS.0 as f32 / SERVER_BANNER_DIMENSIONS.1 as f32;

#[derive(Clone, Copy)]
pub(super) enum ArtworkTarget {
    ServerIcon,
    ServerBanner,
    Avatar,
    ProfileBanner,
}

/// Keep the entire toolbar and footer visible before allocating crop space.
fn artwork_preview_height(viewport: f32, width: f32, rem: f32, has_error: bool) -> f32 {
    let panel_height = (viewport - 2. * rem).min(510. * rem / 16.);
    // The width breakpoint scales with text and controls, not physical pixels.
    let reserved = (if width >= 22. * rem { 14. } else { 18. } + if has_error { 3. } else { 0. }) * rem;
    (panel_height - reserved).clamp(1., (310. * rem / 16.).max(1.))
}

impl ArtworkTarget {
    fn dimensions(self) -> (u32, u32) {
        match self {
            Self::ServerIcon => (512, 512),
            Self::ServerBanner => SERVER_BANNER_DIMENSIONS,
            Self::Avatar => (256, 256),
            Self::ProfileBanner => (600, 240),
        }
    }
}

#[derive(Clone, Copy)]
struct Transform {
    zoom: f32,
    x: f32,
    y: f32,
    turns: u8,
    mirror: bool,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            x: 0.0,
            y: 0.0,
            turns: 0,
            mirror: false,
        }
    }
}

impl Transform {
    fn oriented(self, source: &DynamicImage) -> std::borrow::Cow<'_, DynamicImage> {
        use std::borrow::Cow;
        let rotated = match self.turns {
            1 => Cow::Owned(source.rotate90()),
            2 => Cow::Owned(source.rotate180()),
            3 => Cow::Owned(source.rotate270()),
            _ => Cow::Borrowed(source),
        };
        if self.mirror {
            Cow::Owned(rotated.fliph())
        } else {
            rotated
        }
    }

    fn crop_window(self, w: f32, h: f32, (out_w, out_h): (u32, u32)) -> CropWindow {
        let ratio = out_w as f32 / out_h as f32;
        let width = w.min(h * ratio) / self.zoom;
        let height = width / ratio;
        let travel_x = (w - width).max(0.);
        let travel_y = (h - height).max(0.);
        CropWindow {
            width,
            height,
            travel_x,
            travel_y,
            x: travel_x * (self.x + 1.) / 2.,
            y: travel_y * (self.y + 1.) / 2.,
        }
    }

    fn crop(
        self,
        source: &DynamicImage,
        dimensions: (u32, u32),
        filter: FilterType,
    ) -> DynamicImage {
        let source = self.oriented(source);
        let (w, h) = (source.width(), source.height());
        let rect = self.crop_window(w as f32, h as f32, dimensions);
        let cw = (rect.width.round() as u32).clamp(1, w);
        let ch = (rect.height.round() as u32).clamp(1, h);
        let x = (rect.x.round() as u32).min(w - cw);
        let y = (rect.y.round() as u32).min(h - ch);
        source
            .crop_imm(x, y, cw, ch)
            .resize_exact(dimensions.0, dimensions.1, filter)
    }
}

struct CropWindow {
    width: f32,
    height: f32,
    x: f32,
    y: f32,
    travel_x: f32,
    travel_y: f32,
}

pub(super) struct ArtworkEditor {
    target: ArtworkTarget,
    source: Arc<DynamicImage>,
    animated: Option<Arc<Vec<Frame>>>,
    thumbnail: DynamicImage,
    previews: [Option<Arc<RenderImage>>; 8],
    transform: Transform,
    zoom_slider: Entity<SliderState>,
    pub(super) pending: bool,
    drag_origin: Option<Point<Pixels>>,
}

impl ArtworkEditor {
    fn preview_index(&self) -> usize {
        usize::from(self.transform.turns) * 2 + usize::from(self.transform.mirror)
    }

    fn prepare_orientation(&mut self) {
        let index = self.preview_index();
        if self.previews[index].is_none() {
            let transform = self.transform;
            let preview = match &self.animated {
                Some(frames) => render_animated(frames, |image| {
                    transform.oriented(image).into_owned().thumbnail(960, 960)
                }),
                None => render_image(&transform.oriented(&self.thumbnail)),
            };
            self.previews[index] = Some(preview);
        }
    }

    fn preview(&self) -> &Arc<RenderImage> {
        self.previews[self.preview_index()]
            .as_ref()
            .expect("prepared orientation")
    }

    fn crop_window(&self) -> CropWindow {
        let mut w = self.source.width();
        let mut h = self.source.height();
        if self.transform.turns % 2 != 0 {
            std::mem::swap(&mut w, &mut h);
        }
        self.transform
            .crop_window(w as f32, h as f32, self.target.dimensions())
    }
}

fn render_image(image: &DynamicImage) -> Arc<RenderImage> {
    let mut pixels = image.to_rgba8();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(pixels)]))
}

// GIF preview and final rendering use every frame with its individual delay.
fn render_animated(
    frames: &[Frame],
    transform: impl Fn(&DynamicImage) -> DynamicImage,
) -> Arc<RenderImage> {
    let frames: Vec<Frame> = frames.iter().map(|frame| {
        let image = DynamicImage::ImageRgba8(frame.buffer().clone());
        let mut pixels = transform(&image).into_rgba8();
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        Frame::from_parts(pixels, 0, 0, frame.delay())
    }).collect();
    Arc::new(RenderImage::new(frames))
}

// Bound animated artwork both by source canvas and by total decompressed frames.
fn load_gif(path: &Path) -> anyhow::Result<Option<Vec<Frame>>> {
    ensure!(path.metadata()?.len() <= 24 * 1024 * 1024,
        tr("artwork.the_file_exceeds_24_mb"));
    let bytes = std::fs::read(path)?;
    if image::guess_format(&bytes)? != ImageFormat::Gif {
        return Ok(None);
    }
    let decoder = GifDecoder::new(Cursor::new(bytes))?;
    let (w, h) = decoder.dimensions();
    ensure!(w > 0 && h > 0 && w <= 2048 && h <= 2048,
        tr("artwork.the_image_is_too_large"));
    let mut frames = Vec::new();
    let mut pixels = 0u64;
    for frame in decoder.into_frames() {
        let frame = frame?;
        pixels += u64::from(frame.buffer().width()) * u64::from(frame.buffer().height());
        ensure!(frames.len() < 120 && pixels <= 40_000_000,
            tr("artwork.the_image_is_too_large"));
        frames.push(frame);
    }
    ensure!(!frames.is_empty(), tr("artwork.could_not_open_the_image"));
    Ok(Some(frames))
}

fn encode_gif(frames: &[Frame], transform: Transform, target: ArtworkTarget) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        encoder.set_repeat(Repeat::Infinite)?;
        for frame in frames {
            let original = DynamicImage::ImageRgba8(frame.buffer().clone());
            let cropped = transform.crop(&original, target.dimensions(), FilterType::Lanczos3);
            encoder.encode_frame(Frame::from_parts(cropped.into_rgba8(), 0, 0, frame.delay()))?;
        }
    }
    Ok(bytes)
}

fn crop_mask(left: f32, top: f32, width: f32, height: f32, round: bool) -> impl IntoElement {
    canvas(
        |bounds, _, _| bounds,
        move |_, bounds, window, _| {
            let right = left + width;
            let bottom = top + height;
            let origin = bounds.origin;
            let at = |x: f32, y: f32| origin + point(px(x), px(y));
            let mut mask = PathBuilder::fill();
            mask.move_to(origin);
            mask.line_to(bounds.top_right());
            mask.line_to(bounds.bottom_right());
            mask.line_to(bounds.bottom_left());
            mask.close();

            let mut outline = PathBuilder::stroke(px(2.));
            let mut trace = |position, start| {
                if start {
                    mask.move_to(position);
                    outline.move_to(position);
                } else {
                    mask.line_to(position);
                    outline.line_to(position);
                }
            };
            if round {
                let radius = width / 2.;
                for step in 0..64 {
                    let angle = std::f32::consts::TAU * step as f32 / 64.;
                    trace(
                        at(
                            left + radius + radius * angle.cos(),
                            top + radius + radius * angle.sin(),
                        ),
                        step == 0,
                    );
                }
            } else {
                trace(at(left, top), true);
                trace(at(right, top), false);
                trace(at(right, bottom), false);
                trace(at(left, bottom), false);
            }
            mask.close();
            outline.close();
            if let Ok(path) = mask.build() {
                window.paint_path(path, rgba(0x151219a6));
            }
            if let Ok(path) = outline.build() {
                window.paint_path(path, rgba(0xfffffff0));
            }
        },
    )
    .absolute()
    .inset_0()
}

fn load_image(path: &Path) -> anyhow::Result<DynamicImage> {
    ensure!(
        path.metadata()?.len() <= 24 * 1024 * 1024,
        tr("artwork.the_file_exceeds_24_mb")
    );
    let mut reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .context(tr("artwork.could_not_open_the_image"))?;
    ensure!(
        u64::from(decoder.dimensions().0) * u64::from(decoder.dimensions().1) <= 24_000_000
            && decoder.total_bytes() <= 128 * 1024 * 1024,
        tr("artwork.the_image_is_too_large")
    );
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

impl Workspace {
    pub(super) fn discard_artwork_editor(&mut self, window: &mut Window) {
        if let Some(editor) = self.artwork.take() {
            for image in editor.previews.into_iter().flatten() {
                let _ = window.drop_image(image);
            }
        }
    }

    pub(super) fn choose_artwork(
        &mut self,
        target: ArtworkTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sequence) = self.modal.as_ref().map(|modal| modal.sequence) else {
            return;
        };
        if self.artwork_loading || self.artwork.is_some() {
            return;
        }
        self.artwork_error = None;
        self.artwork_loading = true;
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("artwork.choose_image").into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |view, cx| {
            let result: anyhow::Result<Option<(DynamicImage, Option<Vec<Frame>>, DynamicImage, Arc<RenderImage>)>> =
                async {
                    let Some(path) = dialog.await??.and_then(|paths| paths.into_iter().next())
                    else {
                        return Ok(None);
                    };
                    let result = runtime
                        .spawn_blocking(move || {
                            let animated = load_gif(&path)?;
                            let source = match &animated {
                                Some(frames) => DynamicImage::ImageRgba8(frames[0].buffer().clone()),
                                None => load_image(&path)?,
                            };
                            let thumbnail = source.thumbnail(960, 960);
                            let preview = match &animated {
                                Some(frames) => render_animated(frames, |image| image.thumbnail(960, 960)),
                                None => render_image(&thumbnail),
                            };
                            Ok::<_, anyhow::Error>((source, animated, thumbnail, preview))
                        })
                        .await??;
                    Ok(Some(result))
                }
                .await;
            let _ = view.update_in(cx, |view, _, cx| {
                if view.modal.as_ref().map(|modal| modal.sequence) != Some(sequence) {
                    return;
                }
                view.artwork_loading = false;
                match result {
                    Ok(Some((source, animated, thumbnail, preview))) => {
                        let zoom_slider = cx.new(|_| {
                            SliderState::new()
                                .min(1.)
                                .max(4.)
                                .step(0.01)
                                .default_value(1.)
                        });
                        cx.subscribe(&zoom_slider, |view, _, event: &SliderEvent, cx| {
                            if let (
                                Some(editor),
                                SliderEvent::Change(gpui_component::slider::SliderValue::Single(
                                    value,
                                )),
                            ) = (
                                view.artwork.as_mut().filter(|editor| !editor.pending),
                                event,
                            ) {
                                editor.transform.zoom = *value;
                                cx.notify();
                            }
                        })
                        .detach();
                        let mut previews: [Option<Arc<RenderImage>>; 8] = Default::default();
                        previews[0] = Some(preview);
                        view.artwork = Some(ArtworkEditor {
                            target,
                            source: Arc::new(source),
                            animated: animated.map(Arc::new),
                            thumbnail,
                            previews,
                            transform: Transform::default(),
                            zoom_slider,
                            pending: false,
                            drag_origin: None,
                        });
                    }
                    Ok(None) => {}
                    Err(error) => {
                        view.artwork_error = Some(crate::locale::tf!(
                            "artwork.could_not_open_the_file",
                            error = error
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn save_artwork(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(session), Some(modal), Some(editor)) = (
            self.session.clone(),
            self.modal.as_ref(),
            self.artwork.as_mut(),
        ) else {
            return;
        };
        if editor.pending {
            return;
        }
        editor.pending = true;
        self.artwork_error = None;
        let (sequence, target, transform, source, animated) = (
            modal.sequence,
            editor.target,
            editor.transform,
            editor.source.clone(),
            editor.animated.clone(),
        );
        let api = self.api.clone();
        let task = self.runtime.spawn(async move {
            let (bytes, preview, gif) = tokio::task::spawn_blocking(move || {
                if let Some(frames) = &animated {
                    let encoded = encode_gif(frames, transform, target)?;
                    if matches!(target, ArtworkTarget::Avatar | ArtworkTarget::ProfileBanner) {
                        ensure!(encoded.len() <= 8_000_000, "GIF exceeds the 8 MB profile image limit");
                    }
                    let preview = render_animated(frames, |frame| {
                        transform.crop(frame, target.dimensions(), FilterType::Lanczos3)
                            .thumbnail(360, 360)
                    });
                    Ok::<_, anyhow::Error>((encoded, preview, true))
                } else {
                    let mut png = Cursor::new(Vec::new());
                    let cropped = transform.crop(&source, target.dimensions(), FilterType::Lanczos3);
                    cropped.write_to(&mut png, ImageFormat::Png)?;
                    Ok::<_, anyhow::Error>((
                        png.into_inner(), render_image(&cropped.thumbnail(360, 360)), false,
                    ))
                }
            })
            .await??;
            let kind = match target {
                ArtworkTarget::Avatar => "avatar",
                ArtworkTarget::ProfileBanner => "banner",
                _ => "server",
            };
            let url = api.upload_artwork(&session, kind, bytes, gif).await?;
            Ok::<_, anyhow::Error>((url, preview))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                if view.modal.as_ref().map(|modal| modal.sequence) != Some(sequence) {
                    return;
                }
                match result {
                    Ok((url, preview)) => {
                        view.discard_artwork_editor(window);
                        if let Some(ModalContent::ServerSettings(settings)) =
                            view.modal.as_mut().map(|modal| &mut modal.content)
                        {
                            settings.set_uploaded_artwork(target, url, preview);
                        } else {
                            view.record_profile_artwork(target, url, preview, cx);
                        }
                    }
                    Err(error) => {
                        if let Some(editor) = view.artwork.as_mut() {
                            editor.pending = false;
                        }
                        view.artwork_error = Some(crate::locale::tf!(
                            "artwork.could_not_upload_the_image",
                            error = error
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn move_crop(&mut self, position: Point<Pixels>, frame_width: f32, cx: &mut Context<Self>) {
        let Some(editor) = self.artwork.as_mut().filter(|editor| !editor.pending) else {
            return;
        };
        let Some(previous) = editor.drag_origin.replace(position) else {
            return;
        };
        let crop = editor.crop_window();
        let scale = frame_width / crop.width;
        let pan = |value: f32, delta: Pixels, travel: f32| {
            if travel <= f32::EPSILON {
                return value;
            }
            (value - 2. * f32::from(delta) / (travel * scale)).clamp(-1., 1.)
        };
        let x = pan(editor.transform.x, position.x - previous.x, crop.travel_x);
        let y = pan(editor.transform.y, position.y - previous.y, crop.travel_y);
        if (x, y) != (editor.transform.x, editor.transform.y) {
            editor.transform.x = x;
            editor.transform.y = y;
            cx.notify();
        }
    }

    pub(super) fn artwork_body(
        &self,
        editor: &ArtworkEditor,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (out_w, out_h) = editor.target.dimensions();
        let viewport = window.viewport_size();
        let width = super::modals::modal_inner_width(window, 500.).clamp(1., 430.);
        let rem = f32::from(window.rem_size());
        let height = artwork_preview_height(f32::from(viewport.height), width, rem, self.artwork_error.is_some());
        let square = out_w == out_h;
        let round = square && super::people::rounded_portraits(cx);
        let ratio = out_w as f32 / out_h as f32;
        let frame_width = (width * if square { 0.69 } else { 0.84 }).min(height * 0.76 * ratio);
        let frame_height = frame_width / ratio;
        let left = (width - frame_width) / 2.;
        let top = (height - frame_height) / 2.;
        let crop = editor.crop_window();
        let scale = frame_width / crop.width;
        let image_width = (crop.width + crop.travel_x) * scale;
        let image_height = (crop.height + crop.travel_y) * scale;
        let colors = Theme::global(cx).colors;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .id("artwork-preview")
                    .flex_shrink_0()
                    .mx_auto()
                    .relative()
                    .overflow_hidden()
                    .rounded(Theme::global(cx).radius)
                    .w(px(width))
                    .h(px(height))
                    .cursor_grab()
                    .bg(colors.sidebar)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseDownEvent, _, _| {
                            if let Some(editor) =
                                view.artwork.as_mut().filter(|editor| !editor.pending)
                            {
                                editor.drag_origin = Some(event.position);
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            view.move_crop(event.position, frame_width, cx);
                        } else if let Some(editor) = view.artwork.as_mut() {
                            editor.drag_origin = None;
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, _, _, _| {
                            if let Some(editor) = view.artwork.as_mut() {
                                editor.drag_origin = None;
                            }
                        }),
                    )
                    .child(
                        img(editor.preview().clone())
                            .absolute()
                            .left(px(left - crop.x * scale))
                            .top(px(top - crop.y * scale))
                            .w(px(image_width))
                            .h(px(image_height))
                            .object_fit(gpui::ObjectFit::Fill)
                            .id("artwork-animation-preview"),
                    )
                    .child(crop_mask(left, top, frame_width, frame_height, round)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children((!editor.pending).then(|| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w(px(145.))
                            .child(div().text_sm().child(tr("artwork.zoom")))
                            .child(
                                div()
                                    .flex_1().min_w(px(0.)).px_3()
                                    .child(Slider::new(&editor.zoom_slider).horizontal().w_full()),
                            )
                    }))
                    .children(
                        [
                            (
                                "rotate-left",
                                tr("artwork.rotate_left"),
                                crate::server_icons::ROTATE_LEFT,
                                3,
                            ),
                            (
                                "rotate-right",
                                tr("artwork.rotate_right"),
                                crate::server_icons::ROTATE_RIGHT,
                                1,
                            ),
                            (
                                "mirror-image",
                                tr("artwork.flip_horizontally"),
                                crate::server_icons::FLIP,
                                0,
                            ),
                        ]
                        .map(|(id, label, icon, turns)| {
                            super::controls::icon_action(id, label, icon)
                                .disabled(editor.pending)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(editor) =
                                        view.artwork.as_mut().filter(|editor| !editor.pending)
                                    {
                                        if turns == 0 {
                                            editor.transform.mirror = !editor.transform.mirror;
                                        } else {
                                            editor.transform.turns =
                                                (editor.transform.turns + turns) % 4;
                                        }
                                        editor.prepare_orientation();
                                        cx.notify();
                                    }
                                }))
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        super::controls::labelled_action("reset-artwork", tr("common.reset"))
                            .ghost()
                            .disabled(editor.pending)
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(editor) =
                                    view.artwork.as_mut().filter(|editor| !editor.pending)
                                {
                                    editor.transform = Transform::default();
                                    editor
                                        .zoom_slider
                                        .update(cx, |slider, cx| slider.set_value(1., window, cx));
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(format!("{out_w} × {out_h}")),
                    )
                    .child(
                        super::controls::labelled_action("cancel-artwork", tr("common.cancel"))
                            .ghost()
                            .disabled(editor.pending)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.close_modal(window, cx)),
                            ),
                    )
                    .child(
                        super::controls::labelled_action(
                            "save-artwork",
                            if editor.pending {
                                tr("common.loading")
                            } else {
                                tr("common.apply")
                            },
                        )
                        .primary()
                        .disabled(editor.pending)
                        .on_click(cx.listener(|view, _, window, cx| view.save_artwork(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GenericImageView, RgbImage};

    #[test]
    fn preview_leaves_room_for_both_toolbars() {
        assert_eq!(artwork_preview_height(519., 408., 16., false), 263.);
        assert!(artwork_preview_height(519., 250., 16., false) < 263.);
        assert!(artwork_preview_height(519., 408., 16., true) < 263.);
        assert_eq!(artwork_preview_height(100., 100., 16., false), 1.);
    }

    #[test]
    fn crop_pan_rotation_and_flip_preserve_the_target_ratio() {
        let source = DynamicImage::ImageRgb8(RgbImage::from_fn(8, 4, |x, y| {
            image::Rgb([x as u8, y as u8, 0])
        }));
        let crop = |transform, target: ArtworkTarget| {
            let transform: Transform = transform;
            transform.crop(&source, target.dimensions(), FilterType::Nearest)
        };
        let left = crop(
            Transform {
                x: -1.,
                ..Default::default()
            },
            ArtworkTarget::Avatar,
        );
        let right = crop(
            Transform {
                x: 1.,
                ..Default::default()
            },
            ArtworkTarget::Avatar,
        );
        assert_eq!(left.get_pixel(0, 0)[0], 0);
        assert_eq!(right.get_pixel(0, 0)[0], 4);
        let turned = crop(
            Transform {
                turns: 1,
                mirror: true,
                ..Default::default()
            },
            ArtworkTarget::ProfileBanner,
        );
        assert_eq!(turned.dimensions(), (600, 240));
        assert_ne!(turned.get_pixel(0, 0), turned.get_pixel(599, 239));
        assert_eq!(
            crop(Transform::default(), ArtworkTarget::ServerBanner).dimensions(),
            (960, 540)
        );
    }
    #[test]
    fn gif_artwork_crop_preserves_frame_count_and_timing() {
        use image::{Delay, Rgba, RgbaImage};
        let frames: Vec<Frame> = [80, 140].iter().enumerate().map(|(index, delay)| {
            let pixels = RgbaImage::from_pixel(16, 8,
                Rgba([index as u8 * 100, 33, 99, 255]));
            Frame::from_parts(pixels, 0, 0, Delay::from_numer_denom_ms(*delay, 1))
        }).collect();
        let encoded = encode_gif(&frames, Transform::default(), ArtworkTarget::Avatar).unwrap();
        let decoded = GifDecoder::new(Cursor::new(encoded)).unwrap()
            .into_frames().collect_frames().unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].buffer().dimensions(), (256, 256));
        assert_eq!(decoded[0].delay().numer_denom_ms(), (80, 1));
        assert_eq!(decoded[1].delay().numer_denom_ms(), (140, 1));
    }

}
