use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Embed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<EmbedAuthor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<EmbedFooter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<EmbedField>,
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbedAuthor {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbedFooter {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct EmbedField {
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub inline: bool,
}
impl Embed {
    pub fn text_len(&self) -> usize {
        self.title.as_deref().unwrap_or("").chars().count()
            + self.description.as_deref().unwrap_or("").chars().count()
            + self.author.as_ref().map_or(0, |a| a.name.chars().count())
            + self.footer.as_ref().map_or(0, |a| a.text.chars().count())
            + self
                .fields
                .iter()
                .map(|f| f.name.chars().count() + f.value.chars().count())
                .sum::<usize>()
    }
    pub fn valid(&self) -> bool {
        let len =
            |text: &Option<String>, max| text.as_ref().is_none_or(|s| s.chars().count() <= max);
        self.text_len() <= 6000
            && len(&self.title, 256)
            && len(&self.description, 4096)
            && self
                .author
                .as_ref()
                .is_none_or(|a| !a.name.trim().is_empty() && a.name.chars().count() <= 256)
            && self
                .footer
                .as_ref()
                .is_none_or(|a| !a.text.trim().is_empty() && a.text.chars().count() <= 2048)
            && self.fields.len() <= 25
            && self.fields.iter().all(|f| {
                !f.name.trim().is_empty()
                    && !f.value.trim().is_empty()
                    && f.name.chars().count() <= 256
                    && f.value.chars().count() <= 1024
            })
            && self.color.is_none_or(|v| v <= 0xffffff)
            && self
                .timestamp
                .as_ref()
                .is_none_or(|s| s.len() <= 40 && s.contains('T'))
            && [&self.url]
                .iter()
                .all(|v| v.as_ref().is_none_or(|v| !v.starts_with('/')))
            && [&self.url, &self.image_url, &self.thumbnail_url]
                .iter()
                .all(|v| v.as_ref().is_none_or(|v| valid_url(v)))
            && self.author.as_ref().is_none_or(|a| {
                a.url.as_ref().is_none_or(|u| !u.starts_with('/'))
                    && [&a.url, &a.icon_url]
                        .iter()
                        .all(|v| v.as_ref().is_none_or(|v| valid_url(v)))
            })
            && self
                .footer
                .as_ref()
                .is_none_or(|a| a.icon_url.as_ref().is_none_or(|v| valid_url(v)))
            && (self.title.as_ref().is_some_and(|v| !v.trim().is_empty())
                || self
                    .description
                    .as_ref()
                    .is_some_and(|v| !v.trim().is_empty())
                || self.author.is_some()
                || self.footer.is_some()
                || !self.fields.is_empty()
                || self.image_url.is_some()
                || self.thumbnail_url.is_some())
    }
}
pub fn valid_url(value: &str) -> bool {
    if value.starts_with("/uploads/")
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
    {
        return true;
    }
    url::Url::parse(value).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.host_str().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && value.len() <= 2048
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_limits_and_safe_urls() {
        let mut card = Embed {
            description: Some("🎈".repeat(4096)),
            ..Default::default()
        };
        assert!(card.valid());
        card.description.as_mut().unwrap().push('я');
        assert!(!card.valid());
        assert!(!valid_url("javascript:alert(1)"));
        assert!(!valid_url("https://user:pass@example.org"));
        assert!(!valid_url("/uploads/../secret"));
        assert!(valid_url("/uploads/media/picture.webp"));
    }
    #[test]
    fn card_round_trip() {
        let card = Embed {
            title: Some("Новости".into()),
            fields: vec![EmbedField {
                name: "Когда".into(),
                value: "Сегодня".into(),
                inline: true,
            }],
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<Embed>(&serde_json::to_string(&card).unwrap()).unwrap(),
            card
        );
    }
}
