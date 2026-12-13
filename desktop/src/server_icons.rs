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
    decode_image(&bytes, 96, 96, false, ARTWORK_MAX_SIDE)
}

pub(crate) fn decode_banner(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_image(&bytes, 768, 320, false, ARTWORK_MAX_SIDE)
}

pub(crate) fn decode_wallpaper(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    match image::guess_format(bytes).ok()? {
        ImageFormat::Gif => decode_gif(bytes, 768, 768, false),
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP =>
            decode_image(bytes, 2560, 2560, false, ATTACHMENT_MAX_SIDE),
        _ => None,
    }
}

pub(crate) fn decode_attachment(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_attachment_ref(&bytes)
}

pub(crate) fn decode_attachment_ref(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let _perf = gpui::postline_perf::span("media.decode.preview");
    decode_image(bytes, 768, 320, false, ATTACHMENT_MAX_SIDE)
}

/// The viewer's quality variant. Kept separate from reduced chat thumbnails.
/// Both are keyed by the same source, but never confuse a blurred preview
/// with a full-quality image.
pub(crate) fn decode_full_attachment(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_full_attachment_ref(&bytes)
}

pub(crate) fn decode_full_attachment_ref(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let _perf = gpui::postline_perf::span("media.decode.full");
    decode_image(bytes, 4096, 4096, false, ATTACHMENT_MAX_SIDE)
}

/// Decoded off the UI thread and independently cached by image decoder identity.
/// The Gaussian blur changes pixels, never the image's aspect ratio.
pub(crate) fn decode_spoiler(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_spoiler_ref(&bytes)
}

pub(crate) fn decode_spoiler_ref(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let _perf = gpui::postline_perf::span("media.decode.spoiler");
    decode_image(bytes, 768, 320, true, ATTACHMENT_MAX_SIDE)
}

/// Composer previews are already in BGRA. Blur each channel independently
/// and preserve the frame delay; no second source decode is needed.
pub(crate) fn blur_attachment_preview(image: &RenderImage) -> Option<Arc<RenderImage>> {
    let _perf = gpui::postline_perf::span("media.blur.preview");
    let mut frames = Vec::with_capacity(image.frame_count());
    for index in 0..image.frame_count() {
        let size = image.size(index);
        let pixels = image::RgbaImage::from_raw(
            u32::from(size.width), u32::from(size.height), image.as_bytes(index)?.to_vec(),
        )?;
        let pixels = image::imageops::blur(&pixels, 27.0);
        frames.push(Frame::from_parts(pixels, 0, 0, image.delay(index)));
    }
    (!frames.is_empty()).then(|| Arc::new(RenderImage::new(frames)))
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
        let delay = frame.delay();
        let mut pixels = if source_w <= width && source_h <= height {
            frame.into_buffer()
        } else {
            image::DynamicImage::ImageRgba8(frame.into_buffer()).thumbnail(width, height).into_rgba8()
        };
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
        frames.push(Frame::from_parts(pixels, 0, 0, delay));
    }
    (!frames.is_empty()).then(|| Arc::new(RenderImage::new(frames)))
}

fn decode_image(
    bytes: &[u8],
    width: u32,
    height: u32,
    blurred: bool,
    max_source_side: u32,
) -> Option<Arc<RenderImage>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if reader.format()? == ImageFormat::Gif {
        let animated = decode_gif(bytes, width.min(ARTWORK_MAX_SIDE), height.min(ARTWORK_MAX_SIDE), blurred);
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
    let decoded = reader.decode().ok()?;
    // Do not upscale a small original just to make a "thumbnail". The exact
    // original-resolution RenderImage can also be used by the viewer.
    let mut pixels = if max_source_side == ATTACHMENT_MAX_SIDE
        && decoded.width() <= width && decoded.height() <= height {
        decoded.into_rgba8()
    } else {
        decoded.thumbnail(width, height).into_rgba8()
    };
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
pub(crate) const SHIELD: &str = "rail/shield.svg";
pub(crate) const INBOX: &str = "rail/inbox.svg";
pub(crate) const BELL: &str = "rail/bell.svg";
pub(crate) const BACK: &str = "rail/back.svg";
pub(crate) const FORWARD: &str = "rail/forward.svg";
pub(crate) const MAIL: &str = "rail/mail.svg";
pub(crate) const LANGUAGE: &str = "rail/language.svg";
pub(crate) const PEOPLE: &str = "rail/people.svg";
pub(crate) const HISTORY: &str = "rail/history.svg";
pub(crate) const SEARCH: &str = "rail/search.svg";
pub(crate) const PIN: &str = "rail/pin.svg";
pub(crate) fn bookmark_icon(saved: bool) -> &'static str {
    if saved { BOOKMARK_FILLED } else { BOOKMARK }
}

pub(crate) const BOOKMARK: &str = "rail/bookmark.svg";
const BOOKMARK_FILLED: &str = "rail/bookmark-filled.svg";
pub(crate) const CHAT: &str = "rail/chat.svg";
pub(crate) const VOICE: &str = "rail/voice.svg";
pub(crate) const MIC: &str = "rail/mic.svg";
pub(crate) const MIC_OFF: &str = "rail/mic-off.svg";
pub(crate) const HEADPHONES: &str = "rail/headphones.svg";
pub(crate) const HEADPHONES_OFF: &str = "rail/headphones-off.svg";
pub(crate) const CALL_END: &str = "rail/call-end.svg";
pub(crate) const CHECK: &str = "rail/check.svg";
pub(crate) const CLOSE: &str = "icons/close.svg";

pub(crate) const TRASH: &str = "rail/trash.svg";
pub(crate) const PLAY: &str = "rail/play.svg";
pub(crate) const PAUSE: &str = "rail/pause.svg";
pub(crate) const PAPERCLIP: &str = "rail/paperclip.svg";
pub(crate) const DOWNLOAD: &str = "rail/download.svg";
pub(crate) const LINK: &str = "rail/link.svg";
pub(crate) const ZOOM_IN: &str = "rail/zoom-in.svg";
pub(crate) const ZOOM_OUT: &str = "rail/zoom-out.svg";
pub(crate) const FIT: &str = "rail/fit.svg";
pub(crate) const REPLY: &str = "rail/reply.svg";
pub(crate) const ID: &str = "rail/id.svg";
pub(crate) const EYE: &str = "rail/eye.svg";
pub(crate) const STICKER: &str = "rail/sticker.svg";
pub(crate) const EMOJI: &str = "rail/emoji.svg";
pub(crate) const PLUGIN: &str = "rail/plugin.svg";
pub(crate) const MUTE: &str = "rail/mute.svg";
pub(crate) const CLOCK: &str = "rail/clock.svg";
pub(crate) const FOLDER: &str = "rail/folder.svg";
pub(crate) const CROWN: &str = "rail/crown.svg";

pub(crate) const CAMERA: &str = "rail/camera.svg";
pub(crate) const MONITOR: &str = "rail/monitor.svg";

pub(crate) const MOBILE: &str = "rail/mobile.svg";

pub(crate) fn action_icon(path: &'static str) -> Icon {
    Icon::empty().path(path)
}

pub(crate) struct RailAssets;

impl AssetSource for RailAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let asset = match path {
            "icons/chevron-up.svg" => include_bytes!("rail/chevron-up.svg").as_slice(),
            "icons/chevron-down.svg" => include_bytes!("rail/chevron-down.svg").as_slice(),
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
            SHIELD => include_bytes!("rail/shield.svg").as_slice(),
            INBOX => include_bytes!("rail/inbox.svg").as_slice(),
            BELL => include_bytes!("rail/bell.svg").as_slice(),
            BACK => include_bytes!("rail/back.svg").as_slice(),
            FORWARD => include_bytes!("rail/forward.svg").as_slice(),
            MAIL => include_bytes!("rail/mail.svg").as_slice(),
            LANGUAGE => include_bytes!("rail/language.svg").as_slice(),
            PEOPLE => include_bytes!("rail/people.svg").as_slice(),
            HISTORY => include_bytes!("rail/history.svg").as_slice(),
            SEARCH => include_bytes!("rail/search.svg").as_slice(),
            CHAT => include_bytes!("rail/chat.svg").as_slice(),
            PIN => include_bytes!("rail/pin.svg").as_slice(),
            BOOKMARK_FILLED => include_bytes!("rail/bookmark-filled.svg").as_slice(),
            BOOKMARK => include_bytes!("rail/bookmark.svg").as_slice(),
            VOICE => include_bytes!("rail/voice.svg").as_slice(),
            MIC => include_bytes!("rail/mic.svg").as_slice(),
            MIC_OFF => include_bytes!("rail/mic-off.svg").as_slice(),
            HEADPHONES => include_bytes!("rail/headphones.svg").as_slice(),
            HEADPHONES_OFF => include_bytes!("rail/headphones-off.svg").as_slice(),
            CALL_END => include_bytes!("rail/call-end.svg").as_slice(),
            CHECK => include_bytes!("rail/check.svg").as_slice(),
            CLOSE => include_bytes!("rail/close.svg").as_slice(),
            TRASH => include_bytes!("rail/trash.svg").as_slice(),
            PLAY => include_bytes!("rail/play.svg").as_slice(),
            PAUSE => include_bytes!("rail/pause.svg").as_slice(),
            PAPERCLIP => include_bytes!("rail/paperclip.svg").as_slice(),
            DOWNLOAD => include_bytes!("rail/download.svg").as_slice(),
            LINK => include_bytes!("rail/link.svg").as_slice(),
            ZOOM_IN => include_bytes!("rail/zoom-in.svg").as_slice(),
            ZOOM_OUT => include_bytes!("rail/zoom-out.svg").as_slice(),
            FIT => include_bytes!("rail/fit.svg").as_slice(),
            REPLY => include_bytes!("rail/reply.svg").as_slice(),
            ID => include_bytes!("rail/id.svg").as_slice(),
            EYE => include_bytes!("rail/eye.svg").as_slice(),
            STICKER => include_bytes!("rail/sticker.svg").as_slice(),
            EMOJI => include_bytes!("rail/emoji.svg").as_slice(),
            PLUGIN => include_bytes!("rail/plugin.svg").as_slice(),
            MUTE => include_bytes!("rail/mute.svg").as_slice(),
            CLOCK => include_bytes!("rail/clock.svg").as_slice(),
            FOLDER => include_bytes!("rail/folder.svg").as_slice(),
            CROWN => include_bytes!("rail/crown.svg").as_slice(),
            CAMERA => include_bytes!("rail/camera.svg").as_slice(),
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
            SHIELD,
            BELL,
            INBOX,
            BACK,
            FORWARD,
            MAIL,
            LANGUAGE,
            PEOPLE,
            HISTORY,
            SEARCH,
            CHAT,
            VOICE,
            MIC,
            MIC_OFF,
            HEADPHONES,
            HEADPHONES_OFF,
            CALL_END,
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
            STICKER,
            EMOJI,
            PLUGIN,
            MUTE,
            CLOCK,
            FOLDER,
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
    fn image_decoder_accepts_artwork_and_rejects_invalid_bytes() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgba8(128, 128)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        assert!(decode_icon(bytes.into_inner()).is_some());
        assert!(decode_icon(b"invalid image".to_vec()).is_none());
    }
}
