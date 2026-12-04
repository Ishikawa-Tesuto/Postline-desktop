//! An independent image surface: zoom/pan never invalidates chat history.
use super::{controls, media_player::Surface, menus::MenuKind, Workspace};
use crate::{
    locale::tr,
    server_icons as icons,
    ui::menu::{Item, Menu},
};
use gpui::{
    div, img, point, prelude::*, px, App, AppContext, ClipboardItem, Context, DismissEvent, Entity,
    FocusHandle, Focusable, IntoElement, MouseButton, Pixels, Point, Render, RenderImage,
    Subscription, WeakEntity, Window,
};
use gpui_component::Disableable;
use std::{
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug)]
pub(super) struct Source {
    pub source: String,
    pub name: String,
    message: Option<(Surface, u64)>,
}
impl Source {
    pub fn new(
        source: impl Into<String>,
        name: impl Into<String>,
        message: Option<(Surface, u64)>,
    ) -> Self {
        Self {
            source: source.into(),
            name: name.into(),
            message,
        }
    }
}
pub(super) struct Opened {
    pub view: Entity<Viewer>,
    _dismiss: Subscription,
    restore: Option<FocusHandle>,
}
struct Loaded {
    bytes: Arc<Vec<u8>>,
    image: Arc<RenderImage>,
    format: gpui::ImageFormat,
    width: f32,
    height: f32,
}
pub(super) struct Viewer {
    source: Source,
    api: postline_core::Api,
    session: Option<postline_core::Session>,
    runtime: tokio::runtime::Handle,
    cache: super::media_cache::Cache,
    preview: Option<Arc<RenderImage>>,
    focus: FocusHandle,
    loaded: Option<Arc<Loaded>>,
    error: Option<String>,
    zoom: f32,
    pan: Point<f32>,
    drag: Option<Point<Pixels>>,
    saving: bool,
}
fn decode(bytes: impl Into<super::media_cache::Bytes>) -> anyhow::Result<Loaded> {
    let bytes = bytes.into();
    let reader = image::ImageReader::new(Cursor::new(bytes.as_slice())).with_guessed_format()?;
    let format = match reader.format() {
        Some(image::ImageFormat::Png) => gpui::ImageFormat::Png,
        Some(image::ImageFormat::Jpeg) => gpui::ImageFormat::Jpeg,
        Some(image::ImageFormat::WebP) => gpui::ImageFormat::Webp,
        Some(image::ImageFormat::Gif) => gpui::ImageFormat::Gif,
        _ => anyhow::bail!(tr("viewer.unsupported_image")),
    };
    let mut reader = reader;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?;
    let (width, height) = (image.width() as f32, image.height() as f32);
    let mut pixels = image.thumbnail(4096, 4096).into_rgba8();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let animation = if matches!(format, gpui::ImageFormat::Gif) {
        crate::server_icons::decode_full_gif(&bytes)
    } else {
        None
    };
    let rendered =
        animation.unwrap_or_else(|| Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])));
    Ok(Loaded {
        bytes,
        image: rendered,
        format,
        width,
        height,
    })
}
async fn load(
    cache: super::media_cache::Cache,
    api: postline_core::Api,
    session: Option<postline_core::Session>,
    runtime: tokio::runtime::Handle,
    source: String,
) -> anyhow::Result<Arc<Loaded>> {
    let bytes = runtime
        .spawn(async move { cache.download(&api, session.as_ref(), &source).await })
        .await??;
    Ok(Arc::new(
        runtime.spawn_blocking(move || decode(bytes)).await??,
    ))
}
// GPUI's native image payload on supported platforms should always be real PNG.
#[cfg(any(test, not(target_os = "linux")))]
fn clipboard(loaded: &Loaded) -> anyhow::Result<ClipboardItem> {
    let mut reader =
        image::ImageReader::new(Cursor::new(loaded.bytes.as_ref())).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?;
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(ClipboardItem::new_image(&gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        png.into_inner(),
    )))
}

/// GPUI 0.2.2's Linux clipboard currently does not advertise image/png.
/// Keep an arboard owner alive so a second process can actually paste pixels.
#[cfg(target_os = "linux")]
fn native_clipboard(loaded: &Loaded) -> anyhow::Result<()> {
    use std::borrow::Cow;
    use std::sync::{Mutex, OnceLock};

    static OWNER: OnceLock<Mutex<Option<arboard::Clipboard>>> = OnceLock::new();
    let mut reader =
        image::ImageReader::new(Cursor::new(loaded.bytes.as_ref())).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode()?.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut owner = OWNER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map_err(|_| anyhow::anyhow!("native image clipboard lock poisoned"))?;
    if owner.is_none() {
        *owner = Some(arboard::Clipboard::new()?);
    }
    owner.as_mut().expect("clipboard initialized").set_image(
        arboard::ImageData {
            width: width as usize,
            height: height as usize,
            bytes: Cow::Owned(rgba.into_raw()),
        },
    )?;
    Ok(())
}

// Returning None means the native clipboard has already been written: do NOT
// call GPUI afterwards, as that replaces the actual Linux image MIME payload.
fn copy_for_platform(loaded: &Loaded) -> anyhow::Result<Option<ClipboardItem>> {
    #[cfg(target_os = "linux")]
    {
        native_clipboard(loaded)?;
        Ok(None)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Some(clipboard(loaded)?))
    }
}
fn file_name(name: &str, format: &gpui::ImageFormat) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or("");
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '\0'))
        .take(255)
        .collect();
    let name = name.trim();
    let actual_extension = match format {
        gpui::ImageFormat::Jpeg => "jpg",
        gpui::ImageFormat::Webp => "webp",
        gpui::ImageFormat::Gif => "gif",
        _ => "png",
    };
    let extension = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("");
    let matching = extension.eq_ignore_ascii_case(actual_extension)
        || (*format == gpui::ImageFormat::Jpeg && extension.eq_ignore_ascii_case("jpeg"));
    if matching {
        return name.to_string();
    }
    // A legacy server may return WebP bytes for a JPG upload. Never suggest
    // saving WebP bytes as .jpg; the original cannot be reconstructed here.
    let stem = Path::new(name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("image");
    format!("{stem}.{actual_extension}")
}

fn safe_attachment_name(name: &str) -> String {
    let basename = name.rsplit(['/', '\\']).next().unwrap_or("");
    let basename: String = basename
        .chars()
        .filter(|c| !c.is_control() && *c != ':')
        .take(255)
        .collect();
    let basename = basename.trim();
    if basename.is_empty() || matches!(basename, "." | "..") {
        "attachment".to_string()
    } else {
        basename.to_string()
    }
}

fn directory() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::document_dir)
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir)
}
fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| std::io::Error::other("invalid image path"))?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}
impl Workspace {
    pub(super) fn open_image_viewer(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_context_menu_now(window, cx);
        if let Some(open) = self.image_viewer.take() {
            open.view.update(cx, |viewer, cx| viewer.release(cx));
            if let Some(focus) = open.restore {
                focus.focus(window);
            }
        }
        let restore = window.focused(cx);
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        let cache = self.attachments.downloads.clone();
        let preview = self.image_cache.lock().ok().and_then(|cache|
            cache.get(&source.source, crate::server_icons::decode_attachment));
        let view = cx.new(|cx| Viewer {
            source,
            api,
            session,
            runtime,
            cache,
            preview,
            focus: cx.focus_handle(),
            loaded: None,
            error: None,
            zoom: 1.,
            pan: point(0., 0.),
            drag: None,
            saving: false,
        });
        view.focus_handle(cx).focus(window);
        let dismiss = cx.subscribe_in(
            &view,
            window,
            |workspace, entity, _: &DismissEvent, window, cx| {
                if workspace
                    .image_viewer
                    .as_ref()
                    .is_some_and(|open| &open.view == entity)
                {
                    workspace.close_image_viewer(window, cx);
                }
            },
        );
        view.update(cx, |view, cx| view.load(cx));
        self.image_viewer = Some(Opened {
            view,
            _dismiss: dismiss,
            restore,
        });
        cx.notify();
    }
    pub(super) fn close_image_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_context_menu_now(window, cx);
        if let Some(open) = self.image_viewer.take() {
            open.view.update(cx, |viewer, cx| viewer.release(cx));
            if let Some(focus) = open.restore {
                focus.focus(window);
            }
        }
        cx.notify();
    }
    pub(super) fn open_image_menu(
        &mut self,
        source: Source,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if source.message.is_some_and(|(surface, id)| {
            self.try_open_message_menu_with_image(id, surface, &source, position, window, cx)
        }) {
            return;
        }
        let key = source.source.clone();
        let weak = cx.weak_entity();
        let revision = self.account_revision;
        let menu = Menu::build(window, cx, move |menu, _, _| {
            image_items(menu, source, weak, revision)
        });
        self.show_context_menu(MenuKind::Image(key), menu, position, window, cx);
    }
    pub(super) fn copy_source_image(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_context_menu_now(window, cx);
        let revision = self.account_revision;
        let cache = self.attachments.downloads.clone();
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        cx.spawn(async move |view, cx| {
            let result = async {
                let loaded = load(cache, api, session, runtime.clone(), source.source).await?;
                Ok::<_, anyhow::Error>(runtime.spawn_blocking(move || copy_for_platform(&loaded)).await??)
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                if view.account_revision != revision {
                    return;
                }
                match result {
                    Ok(Some(item)) => cx.write_to_clipboard(item),
                    Ok(None) => {}
                    Err(error) => {
                        view.notice =
                            Some(crate::locale::tf!("viewer.operation_failed", error = error))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    /// Unlike the image viewer, arbitrary files must be downloaded byte-for-byte
    /// without decoding or guessing an extension from their MIME type.
    pub(super) fn save_source_file(
        &mut self,
        source: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_context_menu_now(window, cx);
        let revision = self.account_revision;
        let cache = self.attachments.downloads.clone();
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        let filename = safe_attachment_name(&name);
        let dialog = cx.prompt_for_new_path(&directory(), Some(&filename));
        cx.spawn(async move |view, cx| {
            let result = async {
                let Some(path) = dialog.await?? else {
                    return Ok::<_, anyhow::Error>(());
                };
                let bytes = runtime
                    .spawn(async move { cache.download(&api, session.as_ref(), &source).await })
                    .await??;
                runtime.spawn_blocking(move || save(&path, &bytes)).await??;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision == revision {
                        view.notice = Some(
                            crate::locale::tf!("viewer.operation_failed", error = error),
                        );
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn save_source_image(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_context_menu_now(window, cx);
        let revision = self.account_revision;
        let cache = self.attachments.downloads.clone();
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let loaded = load(cache, api, session, runtime.clone(), source.source).await?;
                let name = file_name(&source.name, &loaded.format);
                let dialog = view.update_in(cx, |view, _, cx| {
                    if view.account_revision != revision {
                        return None;
                    }
                    Some(cx.prompt_for_new_path(&directory(), Some(&name)))
                })?;
                let Some(dialog) = dialog else {
                    return Ok(());
                };
                let Some(path) = dialog.await?? else {
                    return Ok(());
                };
                runtime
                    .spawn_blocking(move || save(&path, &loaded.bytes))
                    .await??;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                let _ = view.update(cx, |view, cx| {
                    if view.account_revision == revision {
                        view.notice =
                            Some(crate::locale::tf!("viewer.operation_failed", error = error));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}
pub(super) fn image_items(
    menu: Menu,
    source: Source,
    view: WeakEntity<Workspace>,
    revision: u64,
) -> Menu {
    let action =
        |label: &'static str,
         icon: &'static str,
         handler: fn(&mut Workspace, Source, &mut Window, &mut Context<Workspace>)| {
            let weak = view.clone();
            let source = source.clone();
            Item::new(label)
                .icon(icons::action_icon(icon))
                .on_click(move |_, window, cx| {
                    let weak = weak.clone();
                    let source = source.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            if view.account_revision == revision {
                                handler(view, source, window, cx);
                            }
                        });
                    });
                })
        };
    let open = action(
        tr("viewer.open"),
        icons::IMAGE,
        Workspace::open_image_viewer,
    );
    let copy = action(
        tr("viewer.copy_image"),
        icons::COPY,
        Workspace::copy_source_image,
    );
    let save = action(
        tr("viewer.save_image"),
        icons::DOWNLOAD,
        Workspace::save_source_image,
    );
    let weak = view;
    let value = source.source;
    menu.item(open).item(copy).item(save).item(
        Item::new(tr("viewer.copy_link"))
            .icon(icons::action_icon(icons::LINK))
            .on_click(move |_, _, cx| {
                let url = weak
                    .update(cx, |view, _| view.api.media_url(&value))
                    .ok()
                    .and_then(Result::ok);
                if let Some(url) = url {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                }
            }),
    )
}
impl gpui::EventEmitter<DismissEvent> for Viewer {}
impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Viewer {
    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(loaded) = self.loaded.take() {
            cx.drop_image(loaded.image.clone(), None);
        }
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        let cache = self.cache.clone();
        let api = self.api.clone();
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        let source = self.source.source.clone();
        cx.spawn(async move |view, cx| {
            let result = load(cache, api, session, runtime, source).await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(image) => view.loaded = Some(image),
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn area(window: &Window) -> (f32, f32, f32) {
        let width = f32::from(window.viewport_size().width);
        let top = if width < 640. { 104. } else { 64. };
        (
            width,
            (f32::from(window.viewport_size().height) - top - 16.).max(1.),
            top,
        )
    }
    fn picture(&self) -> Option<(Arc<RenderImage>, f32, f32)> {
        if let Some(loaded) = &self.loaded {
            Some((loaded.image.clone(), loaded.width, loaded.height))
        } else {
            let image = self.preview.as_ref()?;
            let size = image.size(0);
            Some((image.clone(), size.width.0 as f32, size.height.0 as f32))
        }
    }

    fn fit(&self, window: &Window) -> f32 {
        let (w, h, _) = Self::area(window);
        self.picture()
            .map(|(_, width, height)| {
                ((w - 32.).max(1.) / width)
                    .min((h - 32.).max(1.) / height)
                    .min(1.)
            })
            .unwrap_or(1.)
    }
    fn constrain(&mut self, window: &Window) {
        if let Some(image) = &self.loaded {
            let (w, h, _) = Self::area(window);
            let scale = self.fit(window) * self.zoom;
            self.pan.x = self.pan.x.clamp(
                -((image.width * scale - w) / 2.).max(0.),
                ((image.width * scale - w) / 2.).max(0.),
            );
            self.pan.y = self.pan.y.clamp(
                -((image.height * scale - h) / 2.).max(0.),
                ((image.height * scale - h) / 2.).max(0.),
            );
        }
    }
    fn zoom_by(
        &mut self,
        factor: f32,
        at: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let old = self.zoom;
        self.zoom = (old * factor).clamp(0.1, 16.);
        let ratio = self.zoom / old;
        if let Some(at) = at {
            let (w, h, top) = Self::area(window);
            let x = f32::from(at.x) - w / 2.;
            let y = f32::from(at.y) - top - h / 2.;
            self.pan = point(
                self.pan.x * ratio + x * (1. - ratio),
                self.pan.y * ratio + y * (1. - ratio),
            );
        }
        self.constrain(window);
        cx.notify();
    }
    fn reset(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.;
        self.pan = point(0., 0.);
        cx.notify();
    }
    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = self.loaded.clone() else {
            return;
        };
        let task = self.runtime.spawn_blocking(move || copy_for_platform(&loaded));
        cx.spawn(async move |view, cx| {
            let result = async { task.await? }.await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(Some(item)) => cx.write_to_clipboard(item),
                    Ok(None) => {}
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = self.loaded.clone() else {
            return;
        };
        if self.saving {
            return;
        }
        let name = file_name(&self.source.name, &loaded.format);
        let dialog = cx.prompt_for_new_path(&directory(), Some(&name));
        let runtime = self.runtime.clone();
        self.saving = true;
        cx.spawn(async move |view, cx| {
            let result = async {
                if let Some(path) = dialog.await?? {
                    runtime
                        .spawn_blocking(move || save(&path, &loaded.bytes))
                        .await??;
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                view.saving = false;
                if let Err(error) = result {
                    view.error = Some(error.to_string());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.constrain(window);
        let (w, h, top) = Self::area(window);
        let ready = self.loaded.is_some();
        let scale = self.fit(window) * self.zoom;
        let tool = |id, label, icon| {
            controls::icon_action(id, label, icon)
                .text_color(gpui::rgb(0xf2f5f8))
                .size(px(28.))
                .min_w(px(28.))
        };
        let image = self.picture();
        let pan = self.pan;
        div()
            .id("image-viewer")
            .debug_selector(|| "image-viewer".into())
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.focus)
            .key_context("PostlineImageViewer")
            .bg(gpui::rgba(0x000000ed))
            .text_color(gpui::rgb(0xf2f5f8))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let command =
                    event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
                match key {
                    "escape" => cx.emit(DismissEvent),
                    "+" | "=" => view.zoom_by(1.25, None, window, cx),
                    "-" => view.zoom_by(0.8, None, window, cx),
                    "0" => view.reset(cx),
                    "1" => {
                        view.zoom = 1. / view.fit(window);
                        view.constrain(window);
                        cx.notify();
                    }
                    "c" if command => view.copy(cx),
                    "s" if command => view.save(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(DismissEvent);
                }),
            )
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(
                cx.listener(|view, event: &gpui::ScrollWheelEvent, window, cx| {
                    let delta = f32::from(event.delta.pixel_delta(px(16.)).y);
                    view.zoom_by((delta * 0.005).exp(), Some(event.position), window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(
                cx.listener(|view, event: &gpui::MouseMoveEvent, window, cx| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        view.drag = None;
                        return;
                    }
                    if let Some(previous) = view.drag.replace(event.position) {
                        let delta = event.position - previous;
                        view.pan.x += f32::from(delta.x);
                        view.pan.y += f32::from(delta.y);
                        view.constrain(window);
                        cx.notify();
                    } else {
                        view.drag = None;
                    }
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.drag = None;
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(top))
                    .left_0()
                    .right_0()
                    .bottom(px(16.))
                    .overflow_hidden()
                    .when_some(image, |area, (image, width, height)| {
                        area.child(
                            div()
                                .id("viewer-image")
                                .debug_selector(|| "viewer-image".into())
                                .absolute()
                                .left(px((w - width * scale) / 2. + pan.x))
                                .top(px((h - height * scale) / 2. + pan.y))
                                .w(px(width * scale))
                                .h(px(height * scale))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                                        view.drag = Some(event.position);
                                        cx.stop_propagation();
                                    }),
                                )
                                .child(
                                    img(image)
                                        .size_full()
                                        .object_fit(gpui::ObjectFit::Contain)
                                        .id("image-viewer-animation"),
                                ),
                        )
                    })
                    .when_some(self.error.clone(), |area, error| {
                        area.child(div().size_full().flex().items_center().justify_center()
                            .text_sm().child(error))
                    }),
            )
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .left(px(16.))
                    .right(px(16.))
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .min_w(px(0.))
                            .max_w(px(if w < 640. { w - 32. } else { w * 0.4 }))
                            .truncate()
                            .text_sm()
                            .child(self.source.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .p_1()
                            .rounded(gpui_component::Theme::global(cx).radius)
                            .bg(gpui::rgba(0x20242beb))
                            .child(
                                tool("viewer-minus", tr("viewer.zoom_out"), icons::ZOOM_OUT)
                                    .disabled(!ready)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.zoom_by(0.8, None, window, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .w(px(48.))
                                    .text_sm()
                                    .text_center()
                                    .child(format!("{:.0}%", scale * 100.)),
                            )
                            .child(
                                tool("viewer-plus", tr("viewer.zoom_in"), icons::ZOOM_IN)
                                    .disabled(!ready)
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.zoom_by(1.25, None, window, cx)
                                    })),
                            )
                            .child(
                                tool("viewer-fit", tr("viewer.fit"), icons::FIT)
                                    .on_click(cx.listener(|view, _, _, cx| view.reset(cx))),
                            )
                            .child(
                                tool("viewer-copy", tr("viewer.copy_image"), icons::COPY)
                                    .disabled(!ready)
                                    .on_click(cx.listener(|view, _, _, cx| view.copy(cx))),
                            )
                            .child(
                                tool("viewer-save", tr("viewer.save_image"), icons::DOWNLOAD)
                                    .disabled(!ready || self.saving)
                                    .on_click(cx.listener(|view, _, _, cx| view.save(cx))),
                            )
                            .when(!self.api.is_local_attachment(&self.source.source), |bar| {
                                bar.child(
                                    tool("viewer-original", tr("viewer.original"), icons::LINK)
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if let Ok(url) = view.api.media_url(&view.source.source) {
                                                cx.open_url(&url);
                                            }
                                        })),
                                )
                            })
                            .child(
                                tool("viewer-close", tr("common.close"), icons::CLOSE)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                            ),
                    ),
            )
            .children(self.error.as_ref().filter(|_| ready).map(|error| {
                div()
                    .absolute()
                    .bottom_2()
                    .left_4()
                    .text_sm()
                    .child(error.clone())
            }))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_name_preserves_actual_format() {
        assert_eq!(
            file_name("photo.jpg", &gpui::ImageFormat::Webp),
            "photo.webp"
        );
        assert_eq!(file_name("../猫.png", &gpui::ImageFormat::Png), "猫.png");
        assert_eq!(file_name("写真.jpeg", &gpui::ImageFormat::Jpeg), "写真.jpeg");
        assert_eq!(file_name("folder\\photo.PNG", &gpui::ImageFormat::Png), "photo.PNG");
        assert_eq!(safe_attachment_name("dir/日本語.tar.gz"), "日本語.tar.gz");
        assert_eq!(safe_attachment_name("../../secret.txt"), "secret.txt");
        assert_eq!(safe_attachment_name(".gitignore"), ".gitignore");
    }
    #[test]
    fn decoding_is_bounded_and_rejects_non_images() {
        assert!(decode(b"not an image".to_vec()).is_err());
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;
    #[test]
    fn webp_clipboard_contains_real_opaque_png_at_original_dimensions() {
        let original = image::RgbaImage::from_pixel(37, 23, image::Rgba([210, 40, 90, 255]));
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(original)
            .write_to(&mut encoded, image::ImageFormat::WebP)
            .unwrap();
        let loaded = decode(encoded.into_inner()).unwrap();
        let item = clipboard(&loaded).unwrap();
        let gpui::ClipboardEntry::Image(image) = &item.entries()[0] else {
            panic!("missing clipboard image")
        };
        assert_eq!(image.format(), gpui::ImageFormat::Png);
        assert!(image.bytes().starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(image.bytes()).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), (37, 23));
        assert_eq!(decoded.get_pixel(10, 10).0, [210, 40, 90, 255]);
    }
}
