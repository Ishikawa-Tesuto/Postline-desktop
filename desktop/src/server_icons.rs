use std::{borrow::Cow, io::Cursor, sync::Arc};

use gpui::{AssetSource, RenderImage, SharedString};
use gpui_component::Icon;
use image::{codecs::gif::GifDecoder, AnimationDecoder, Frame, ImageDecoder, ImageFormat, ImageReader, Limits};
use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn initial(name: &str) -> String {
    let name = name.trim_start();
    let Some(first) = name
        .graphemes(true)
        .find(|grapheme| grapheme.chars().any(char::is_alphabetic))
        .or_else(|| name.graphemes(true).next())
    else {
        return "?".into();
    };
    let uppercase = first.to_uppercase();
    if uppercase.graphemes(true).count() == 1 {
        uppercase
    } else {
        first.into()
    }
}

const ARTWORK_MAX_SIDE: u32 = 2048;
const ATTACHMENT_MAX_SIDE: u32 = 8192;

pub(crate) fn decode_icon(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_image(bytes, 96, 96, false, ARTWORK_MAX_SIDE)
}

pub(crate) fn decode_banner(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_image(bytes, 768, 320, false, ARTWORK_MAX_SIDE)
}

pub(crate) fn decode_attachment(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_image(bytes, 768, 320, false, ATTACHMENT_MAX_SIDE)
}

pub(crate) fn decode_full_gif(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    decode_gif(bytes, ARTWORK_MAX_SIDE, ARTWORK_MAX_SIDE, false)
}

/// Decoded off the UI thread and independently cached by image decoder identity.
/// The Gaussian blur changes pixels, never the image's aspect ratio.
pub(crate) fn decode_spoiler(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_image(bytes, 768, 320, true, ATTACHMENT_MAX_SIDE)
}

// Keep GIF frame delays so profiles, server icons and banners animate natively in GPUI.
// Bounds are enforced before and during decoding to avoid excessive GPU memory.
fn decode_gif(bytes: &[u8], width: u32, height: u32, blurred: bool) -> Option<Arc<RenderImage>> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
    let (source_w, source_h) = decoder.dimensions();
    if source_w == 0 || source_h == 0 || source_w > ARTWORK_MAX_SIDE || source_h > ARTWORK_MAX_SIDE {
        return None;
    }
    let mut frames = Vec::new();
    let mut pixels_total = 0u64;
    for frame in decoder.into_frames() {
        let frame = frame.ok()?;
        let mut pixels = image::DynamicImage::ImageRgba8(frame.buffer().clone())
            .thumbnail(width, height)
            .into_rgba8();
        pixels_total += u64::from(pixels.width()) * u64::from(pixels.height());
        if frames.len() >= 120 || pixels_total > 40_000_000 {
            return None;
        }
        if blurred {
            pixels = image::imageops::blur(&pixels, 27.0);
        }
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        frames.push(Frame::from_parts(pixels, 0, 0, frame.delay()));
    }
    (!frames.is_empty()).then(|| Arc::new(RenderImage::new(frames)))
}

fn decode_image(
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    blurred: bool,
    max_source_side: u32,
) -> Option<Arc<RenderImage>> {
    let mut reader = ImageReader::new(Cursor::new(bytes.as_slice()))
        .with_guessed_format()
        .ok()?;
    if reader.format()? == ImageFormat::Gif {
        let animated = decode_gif(&bytes, width, height, blurred);
        if animated.is_some() || max_source_side == ARTWORK_MAX_SIDE {
            return animated;
        }
        // Attachments outside the animation budget can still show their first frame.
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(max_source_side);
    limits.max_image_height = Some(max_source_side);
    limits.max_alloc = Some(if max_source_side == ATTACHMENT_MAX_SIDE {
        96 * 1024 * 1024
    } else {
        24 * 1024 * 1024
    });
    reader.limits(limits);
    let mut pixels = reader.decode().ok()?.thumbnail(width, height).into_rgba8();
    if blurred {
        pixels = image::imageops::blur(&pixels, 27.0);
    }
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![Frame::new(pixels)])))
}

pub(crate) const FLIP: &str = "rail/flip.svg";
pub(crate) const ROTATE_RIGHT: &str = "rail/rotate-right.svg";
pub(crate) const ROTATE_LEFT: &str = "rail/rotate-left.svg";
pub(crate) const EMBED: &str = "rail/embed.svg";
pub(crate) const IMAGE: &str = "rail/image.svg";
pub(crate) const MORE: &str = "rail/more.svg";
pub(crate) const EDIT: &str = "rail/edit.svg";
pub(crate) const ADD: &str = "rail/add.svg";
pub(crate) const JOIN: &str = "rail/join.svg";
pub(crate) const COPY: &str = "rail/copy.svg";
pub(crate) const SETTINGS: &str = "rail/settings.svg";
pub(crate) const INBOX: &str = "rail/inbox.svg";
pub(crate) const BELL: &str = "rail/bell.svg";
pub(crate) const MAIL: &str = "rail/mail.svg";
pub(crate) const PEOPLE: &str = "rail/people.svg";
pub(crate) const HISTORY: &str = "rail/history.svg";
pub(crate) const SEARCH: &str = "rail/search.svg";
pub(crate) const CHAT: &str = "rail/chat.svg";
pub(crate) const CHECK: &str = "rail/check.svg";
pub(crate) const CLOSE: &str = "icons/close.svg";

pub(crate) const TRASH: &str = "rail/trash.svg";
pub(crate) const PAPERCLIP: &str = "rail/paperclip.svg";
pub(crate) const DOWNLOAD: &str = "rail/download.svg";
pub(crate) const LINK: &str = "rail/link.svg";
pub(crate) const ZOOM_IN: &str = "rail/zoom-in.svg";
pub(crate) const ZOOM_OUT: &str = "rail/zoom-out.svg";
pub(crate) const FIT: &str = "rail/fit.svg";
pub(crate) const REPLY: &str = "rail/reply.svg";
pub(crate) const ID: &str = "rail/id.svg";
pub(crate) const EYE: &str = "rail/eye.svg";
pub(crate) const CROWN: &str = "rail/crown.svg";

pub(crate) const MONITOR: &str = "rail/monitor.svg";

pub(crate) const MOBILE: &str = "rail/mobile.svg";

pub(crate) fn action_icon(path: &'static str) -> Icon {
    Icon::empty().path(path)
}

pub(crate) struct RailAssets;

impl AssetSource for RailAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let asset = match path {
            MORE => include_bytes!("rail/more.svg").as_slice(),
            EDIT => include_bytes!("rail/edit.svg").as_slice(),
            EMBED => include_bytes!("rail/embed.svg").as_slice(),
            IMAGE => include_bytes!("rail/image.svg").as_slice(),
            ROTATE_LEFT => include_bytes!("rail/rotate-left.svg").as_slice(),
            ROTATE_RIGHT => include_bytes!("rail/rotate-right.svg").as_slice(),
            FLIP => include_bytes!("rail/flip.svg").as_slice(),
            ADD => include_bytes!("rail/add.svg").as_slice(),
            JOIN => include_bytes!("rail/join.svg").as_slice(),
            COPY => include_bytes!("rail/copy.svg").as_slice(),
            SETTINGS => include_bytes!("rail/settings.svg").as_slice(),
            INBOX => include_bytes!("rail/inbox.svg").as_slice(),
            BELL => include_bytes!("rail/bell.svg").as_slice(),
            MAIL => include_bytes!("rail/mail.svg").as_slice(),
            PEOPLE => include_bytes!("rail/people.svg").as_slice(),
            HISTORY => include_bytes!("rail/history.svg").as_slice(),
            SEARCH => include_bytes!("rail/search.svg").as_slice(),
            CHAT => include_bytes!("rail/chat.svg").as_slice(),
            CHECK => include_bytes!("rail/check.svg").as_slice(),
            CLOSE => include_bytes!("rail/close.svg").as_slice(),
            TRASH => include_bytes!("rail/trash.svg").as_slice(),
            PAPERCLIP => include_bytes!("rail/paperclip.svg").as_slice(),
            DOWNLOAD => include_bytes!("rail/download.svg").as_slice(),
            LINK => include_bytes!("rail/link.svg").as_slice(),
            ZOOM_IN => include_bytes!("rail/zoom-in.svg").as_slice(),
            ZOOM_OUT => include_bytes!("rail/zoom-out.svg").as_slice(),
            FIT => include_bytes!("rail/fit.svg").as_slice(),
            REPLY => include_bytes!("rail/reply.svg").as_slice(),
            ID => include_bytes!("rail/id.svg").as_slice(),
            EYE => include_bytes!("rail/eye.svg").as_slice(),
            CROWN => include_bytes!("rail/crown.svg").as_slice(),
            MONITOR => include_bytes!("rail/monitor.svg").as_slice(),
            MOBILE => include_bytes!("rail/mobile.svg").as_slice(),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(asset)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok([
            ADD,
            JOIN,
            COPY,
            SETTINGS,
            BELL,
            INBOX,
            MAIL,
            PEOPLE,
            HISTORY,
            SEARCH,
            CHAT,
            CHECK,
            CLOSE,
            DOWNLOAD,
            LINK,
            ZOOM_IN,
            ZOOM_OUT,
            FIT,
            REPLY,
            ID,
            EYE,
            CROWN,
            TRASH,
            PAPERCLIP,
            MONITOR,
            MOBILE,
            EDIT,
            MORE,
            IMAGE,
            EMBED,
            ROTATE_LEFT,
            ROTATE_RIGHT,
            FLIP,
        ]
        .into_iter()
        .filter(|asset| asset.starts_with(path))
        .map(Into::into)
        .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_icon, initial};
    use image::{DynamicImage, ImageFormat};

    #[test]
    fn initials_keep_one_visible_character() {
        assert_eq!(initial("  проверка"), "П");
        assert_eq!(initial("e\u{301}quipe"), "E\u{301}");
        assert_eq!(initial("🐦‍🔥 Phoenix"), "P");
        assert_eq!(initial("🐦‍🔥"), "🐦‍🔥");
        assert_eq!(initial("ß"), "ß");
        assert_eq!(initial(" "), "?");
    }

    #[test]
    fn gif_decoder_accepts_animated_frames() {
        use image::{codecs::gif::{GifEncoder, Repeat}, Delay, Frame, RgbaImage};
        let mut buf = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut buf);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for color in [10u8, 200u8] {
                let pixels = RgbaImage::from_pixel(8, 8, image::Rgba([color, 3, 5, 255]));
                encoder.encode_frame(Frame::from_parts(
                    pixels, 0, 0, Delay::from_numer_denom_ms(100, 1),
                )).unwrap();
            }
        }
        assert_eq!(decode_icon(buf.clone()).unwrap().frame_count(), 2);
        assert_eq!(super::decode_spoiler(buf).unwrap().frame_count(), 2);
    }

    #[test]
    fn image_decoder_accepts_artwork_and_rejects_invalid_bytes() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgba8(128, 128)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        assert!(decode_icon(bytes.into_inner()).is_some());
        assert!(decode_icon(b"invalid image".to_vec()).is_none());
    }
}

#[cfg(test)]
mod attachment_preview_tests {
    use super::*;
    #[test]
    fn spoiler_decoder_preserves_aspect_ratio_and_obscures_detail() {
        let mut pixels = image::RgbaImage::new(240, 80);
        for (x, _, pixel) in pixels.enumerate_pixels_mut() {
            *pixel = if x < 120 {
                image::Rgba([0, 0, 0, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            };
        }
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let source = png.into_inner();
        let clean = decode_attachment(source.clone()).unwrap();
        let blurred = decode_spoiler(source).unwrap();
        assert_eq!(clean.size(0), blurred.size(0));
        let size = blurred.size(0);
        let (width, height) = (u32::from(size.width), u32::from(size.height));
        assert_eq!(width, 3 * height);
        let center = ((height / 2 * width + width / 2) * 4) as usize;
        assert!((1..=254).contains(&blurred.as_bytes(0).unwrap()[center]));
    }

    #[test]
    fn four_k_attachment_and_spoiler_share_thumbnail_dimensions() {
        let mut encoded = Cursor::new(Vec::new());
        let pixels = image::RgbaImage::from_pixel(3840, 2160, image::Rgba([25, 55, 180, 255]));
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut encoded, ImageFormat::Png)
            .unwrap();
        let bytes = encoded.into_inner();
        assert!(decode_banner(bytes.clone()).is_none());

        let clean = decode_attachment(bytes.clone()).unwrap();
        let spoiler = decode_spoiler(bytes).unwrap();
        let size = clean.size(0);
        assert_eq!(size, spoiler.size(0));
        assert_eq!(u32::from(size.height), 320);
        assert_eq!(u32::from(size.width), 569);
        assert_eq!(&clean.as_bytes(0).unwrap()[..4], &[180, 55, 25, 255]);
    }

    #[test]
    fn large_gif_uses_a_bounded_still_preview() {
        use image::codecs::gif::GifEncoder;
        let mut bytes = Vec::new();
        GifEncoder::new(&mut bytes)
            .encode_frame(Frame::new(image::RgbaImage::new(2560, 640)))
            .unwrap();

        assert!(decode_full_gif(&bytes).is_none());
        let clean = decode_attachment(bytes.clone()).unwrap();
        let spoiler = decode_spoiler(bytes).unwrap();
        assert_eq!(clean.frame_count(), 1);
        assert_eq!(clean.size(0), spoiler.size(0));
        assert_eq!(u32::from(clean.size(0).width), 768);
        assert_eq!(u32::from(clean.size(0).height), 192);
    }

    #[test]
    fn attachments_still_reject_dimensions_outside_the_decode_budget() {
        let mut encoded = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(ATTACHMENT_MAX_SIDE + 1, 1)
            .write_to(&mut encoded, ImageFormat::Png)
            .unwrap();
        assert!(decode_attachment(encoded.into_inner()).is_none());
    }
}
