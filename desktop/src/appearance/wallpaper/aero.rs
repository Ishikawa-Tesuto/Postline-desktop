//! Only the bundled loop uses this decoder. Keep one canvas and one frame in
//! flight instead of expanding the entire animation into the image atlas.
use super::*;
use gpui::{Context, Render, Window};
use image_webp::WebPDecoder;
use std::{io::Cursor, time::Duration};

type Decoder = WebPDecoder<Cursor<&'static [u8]>>;
const DATA: &[u8] = include_bytes!("../../../assets/themes/aero.webp");

pub(super) struct Loop {
    decoder: Option<Decoder>,
    frame: Arc<RenderImage>,
    delay: Duration,
}

fn next(decoder: &mut Decoder) -> Option<(Arc<RenderImage>, Duration)> {
    let (w, h) = decoder.dimensions();
    let mut pixels = vec![0; decoder.output_buffer_size()?];
    let delay = match decoder.read_frame(&mut pixels) {
        Err(image_webp::DecodingError::NoMoreFrames) => {
            decoder.reset_animation();
            decoder.read_frame(&mut pixels).ok()?
        }
        result => result.ok()?,
    };
    let mut rgba = if decoder.has_alpha() {
        image::RgbaImage::from_raw(w, h, pixels)?
    } else {
        image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, pixels)?).into_rgba8()
    };
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some((
        Arc::new(RenderImage::new([image::Frame::new(rgba)])),
        Duration::from_millis(delay.max(50).into()),
    ))
}

impl Loop {
    pub(super) fn open() -> Option<Self> {
        let mut decoder = Decoder::new(Cursor::new(DATA)).ok()?;
        if !decoder.is_animated() {
            return None;
        }
        let (frame, delay) = next(&mut decoder)?;
        Some(Self {
            decoder: Some(decoder),
            frame,
            delay,
        })
    }

    pub(super) fn poster(&self) -> Arc<RenderImage> {
        self.frame.clone()
    }
}

impl Render for Loop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let options = cx.global::<Wallpaper>().options;
        if window.is_window_active()
            && options.wallpaper_strength > 0
            && cx.global::<AppearancePreferences>().options.animate_modals
        {
            if let Some(mut decoder) = self.decoder.take() {
                let timer = cx.background_executor().timer(self.delay);
                let decode = cx.background_executor().spawn(async move {
                    let result = next(&mut decoder);
                    (decoder, result)
                });
                cx.spawn(async move |this, cx| {
                    timer.await;
                    let (decoder, Some((frame, delay))) = decode.await else {
                        return;
                    };
                    let _ = this.update(cx, |state, cx| {
                        state.delay = delay;
                        state.decoder = Some(decoder);
                        cx.drop_image(std::mem::replace(&mut state.frame, frame), None);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        img(self.frame.clone())
            .size_full()
            .object_fit(if options.wallpaper_fit {
                ObjectFit::Contain
            } else {
                ObjectFit::Cover
            })
    }
}

#[test]
fn bundled_loop_decodes_and_restarts() {
    let mut player = Loop::open().unwrap();
    let decoder = player.decoder.as_mut().unwrap();
    assert!(decoder.num_frames() > 1);
    assert_eq!(decoder.dimensions(), (960, 540));
    decoder.reset_animation();
    assert!(next(decoder).is_some());
}
