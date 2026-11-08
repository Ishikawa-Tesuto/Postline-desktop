//! One uploaded attachment, shared by HTTP history, gateway messages and drafts.
use serde::{Deserialize, Serialize};
pub const ATTACHMENT_COUNT_LIMIT: usize = 10;
pub const ATTACHMENT_LIMIT: u64 = 15_000_000;
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Media {
    #[serde(skip_serializing_if = "is_false")]
    pub spoiler: bool,
    pub url: String,
    pub rel: String,
    pub original_name: String,
    pub filename: String,
    pub mime: String,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
}
fn is_false(value: &bool) -> bool {
    !value
}
impl Media {
    pub fn source(&self) -> &str {
        if self.rel.starts_with("/uploads/") {
            &self.rel
        } else {
            &self.url
        }
    }
    pub fn name(&self) -> &str {
        if self.original_name.is_empty() {
            &self.filename
        } else {
            &self.original_name
        }
    }
    pub fn is_image(&self) -> bool {
        matches!(
            self.mime.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        )
    }
    pub fn kind(&self) -> &'static str {
        if self.is_image() {
            "image"
        } else {
            "file"
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn media_roundtrips_and_legacy_metadata_stays_readable() {
        let media:Media=serde_json::from_value(serde_json::json!({"url":"/uploads/photo.webp","originalName":"写真.png","mime":"image/webp","size":1200,"width":800,"height":600})).unwrap();
        assert!(media.is_image());
        assert_eq!(media.kind(), "image");
        assert_eq!(media.name(), "写真.png");
        assert_eq!(
            media,
            serde_json::from_value(serde_json::to_value(&media).unwrap()).unwrap()
        );
        assert!(!Media {
            mime: "image/svg+xml".into(),
            ..Default::default()
        }
        .is_image());
    }
}

/// Accept historical single attachments as well as new attachment batches.
pub fn deserialize_media<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Media>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        Many(Vec<Media>),
        One(Media),
    }
    Ok(match Option::<Wire>::deserialize(d)? {
        None => Vec::new(),
        Some(Wire::Many(items)) => items,
        Some(Wire::One(item)) => vec![item],
    })
}

#[cfg(test)]
mod batch_tests {
    #[derive(serde::Deserialize)]
    struct Envelope {
        #[serde(default, deserialize_with = "super::deserialize_media")]
        media: Vec<super::Media>,
    }
    #[test]
    fn old_single_media_and_new_spoiler_batches_share_the_wire_format() {
        for wire in [r#"{}"#, r#"{"media":null}"#, r#"{"media":[]}"#] {
            assert!(serde_json::from_str::<Envelope>(wire)
                .unwrap()
                .media
                .is_empty());
        }
        let old: Envelope = serde_json::from_str(r#"{"media":{"url":"/uploads/a"}}"#).unwrap();
        assert_eq!(old.media.len(), 1);
        assert!(!old.media[0].spoiler);
        assert!(
            serde_json::to_value(&old.media[0])
                .unwrap()
                .get("spoiler")
                .is_none(),
            "historical retries must not gain new false fields"
        );
        let batch: Envelope = serde_json::from_str(
            r#"{"media":[{"url":"/uploads/a","spoiler":true},{"url":"/uploads/b"}]}"#,
        )
        .unwrap();
        assert_eq!(batch.media.len(), 2);
        assert!(batch.media[0].spoiler);
        assert!(!batch.media[1].spoiler);
    }
}
