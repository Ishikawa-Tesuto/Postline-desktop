//! Attachment presentation hints. The player checks the downloaded bytes again.
use postline_core::Media;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Kind {
    Audio,
    Video,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Format {
    pub kind: Kind,
    pub mime: &'static str,
    pub demuxer: &'static std::ffi::CStr,
}

impl Format {
    const fn new(kind: Kind, mime: &'static str, demuxer: &'static std::ffi::CStr) -> Self {
        Self {
            kind,
            mime,
            demuxer,
        }
    }

    fn from_filename(name: &str) -> Option<Self> {
        use Kind::{Audio, Video};
        let (_, extension) = name.rsplit_once('.')?;
        Some(match extension.to_ascii_lowercase().as_str() {
            "mp4" | "m4v" => Self::new(Video, "video/mp4", c"mov"),
            "mov" => Self::new(Video, "video/quicktime", c"mov"),
            "webm" => Self::new(Video, "video/webm", c"matroska"),
            "avi" => Self::new(Video, "video/x-msvideo", c"avi"),
            "mkv" => Self::new(Video, "video/x-matroska", c"matroska"),
            "ogv" => Self::new(Video, "video/ogg", c"ogg"),
            "mp3" => Self::new(Audio, "audio/mpeg", c"mp3"),
            "m4a" => Self::new(Audio, "audio/mp4", c"mov"),
            "aac" => Self::new(Audio, "audio/aac", c"aac"),
            "wav" => Self::new(Audio, "audio/wav", c"wav"),
            "flac" => Self::new(Audio, "audio/flac", c"flac"),
            "ogg" | "oga" | "opus" => Self::new(Audio, "audio/ogg", c"ogg"),
            "mka" => Self::new(Audio, "audio/x-matroska", c"matroska"),
            "weba" => Self::new(Audio, "audio/webm", c"matroska"),
            _ => return None,
        })
    }

    pub fn for_media(media: &Media) -> Option<Self> {
        let extension = Self::from_filename(media.name());
        use Kind::{Audio, Video};
        Some(
            match media
                .mime
                .split(';')
                .next()?
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "" | "application/octet-stream" => return extension,
                "video/mp4" | "video/x-m4v" => Self::new(Video, "video/mp4", c"mov"),
                "video/quicktime" => Self::new(Video, "video/quicktime", c"mov"),
                "video/webm" => Self::new(Video, "video/webm", c"matroska"),
                "video/x-msvideo" | "video/avi" => Self::new(Video, "video/x-msvideo", c"avi"),
                "video/x-matroska" => Self::new(Video, "video/x-matroska", c"matroska"),
                "video/ogg" => Self::new(Video, "video/ogg", c"ogg"),
                "audio/mpeg" | "audio/mp3" => Self::new(Audio, "audio/mpeg", c"mp3"),
                "audio/mp4" | "audio/x-m4a" => Self::new(Audio, "audio/mp4", c"mov"),
                "audio/aac" | "audio/x-aac" => Self::new(Audio, "audio/aac", c"aac"),
                "audio/wav" | "audio/x-wav" | "audio/wave" => Self::new(Audio, "audio/wav", c"wav"),
                "audio/flac" | "audio/x-flac" => Self::new(Audio, "audio/flac", c"flac"),
                "audio/ogg" | "audio/opus" => Self::new(Audio, "audio/ogg", c"ogg"),
                "audio/x-matroska" => Self::new(Audio, "audio/x-matroska", c"matroska"),
                "audio/webm" => Self::new(Audio, "audio/webm", c"matroska"),
                "application/ogg" => extension
                    .filter(|format| format.demuxer == c"ogg")
                    .unwrap_or(Self::new(Audio, "audio/ogg", c"ogg")),
                _ => return None,
            },
        )
    }

    pub fn upload_mime(name: &str, bytes: &[u8]) -> &'static str {
        Self::from_filename(name)
            .filter(|format| format.matches_header(bytes))
            .map_or("application/octet-stream", |format| format.mime)
    }

    // These signatures weed out mislabeled files. The forced demuxer validates
    // the actual container, and the player verifies that a matching track exists.
    pub fn matches_header(self, bytes: &[u8]) -> bool {
        match self.demuxer.to_bytes() {
            b"mov" => matches!(
                bytes.get(4..8),
                Some(b"ftyp" | b"moov" | b"mdat" | b"wide" | b"free" | b"skip")
            ),
            b"matroska" => bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]),
            b"ogg" => bytes.starts_with(b"OggS"),
            b"avi" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"AVI "),
            b"wav" => {
                (bytes.starts_with(b"RIFF") || bytes.starts_with(b"RF64"))
                    && bytes.get(8..12) == Some(b"WAVE")
            }
            b"flac" => bytes.starts_with(b"fLaC") || bytes.starts_with(b"ID3"),
            b"mp3" => {
                bytes.starts_with(b"ID3")
                    || matches!(bytes, [0xff, flags, ..] if flags & 0xe0 == 0xe0 && flags & 0x06 != 0)
            }
            b"aac" => {
                bytes.starts_with(b"ID3")
                    || matches!(bytes, [0xff, flags, ..] if flags & 0xf6 == 0xf0)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_uploads_get_a_player_and_mime_takes_precedence() {
        let mut media = Media {
            original_name: "Клип.MP4".into(),
            mime: "application/octet-stream".into(),
            ..Media::default()
        };
        assert_eq!(Format::for_media(&media).unwrap().kind, Kind::Video);
        media.mime = "audio/mp4".into();
        assert_eq!(Format::for_media(&media).unwrap().kind, Kind::Audio);
        media.mime = "image/png".into();
        assert!(Format::for_media(&media).is_none());
    }

    #[test]
    fn upload_mime_requires_matching_container() {
        assert_eq!(Format::upload_mime("mix.WAV", b"RIFF0000WAVE"), "audio/wav");
        assert_eq!(Format::upload_mime("clip.mp4", b"0000ftyp"), "video/mp4");
        assert_eq!(Format::upload_mime("note.opus", b"OggS"), "audio/ogg");
        assert_eq!(
            Format::upload_mime("clip.mp4", b"#EXTM3U"),
            "application/octet-stream"
        );
    }
}
