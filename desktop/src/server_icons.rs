use std::{borrow::Cow, io::Cursor, sync::Arc};

use gpui::{AssetSource, RenderImage, SharedString};
use gpui_component::Icon;
use image::{Frame, ImageReader, Limits};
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

pub(crate) fn decode_icon(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_image(bytes, 96, 96)
}

pub(crate) fn decode_banner(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    decode_image(bytes, 768, 320)
}

fn decode_image(bytes: Vec<u8>, width: u32, height: u32) -> Option<Arc<RenderImage>> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(24 * 1024 * 1024);
    reader.limits(limits);
    let mut pixels = reader.decode().ok()?.thumbnail(width, height).into_rgba8();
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
            CROWN,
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
