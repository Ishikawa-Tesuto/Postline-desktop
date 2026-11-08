//! Catalog-backed localization shared by the client and its networking layer.
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Language(usize);
#[derive(Clone, Copy)]
pub struct Formats {
    pub date: &'static str,
    pub short_date: &'static str,
    pub date_time: &'static str,
    pub short_date_time: &'static str,
    pub message_date_time: &'static str,
    pub time: &'static str,
    pub group_separator: &'static str,
    pub decimal_separator: &'static str,
}
struct Catalog {
    code: &'static str,
    name: &'static str,
    fallback: Option<usize>,
    rule: &'static str,
    formats: Formats,
    messages: &'static [(&'static str, Message)],
}
enum Message {
    Text(&'static str),
    Plural {
        one: Option<&'static str>,
        few: Option<&'static str>,
        many: Option<&'static str>,
        other: &'static str,
    },
}
include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));
static ACTIVE: AtomicUsize = AtomicUsize::new(Language::DEFAULT.0);
impl Default for Language {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl Language {
    pub fn from_tag(tag: &str) -> Option<Self> {
        let tag = tag.split('.').next().unwrap_or(tag).replace('_', "-");
        if tag.eq_ignore_ascii_case("system") {
            return Some(Self(usize::MAX));
        }
        CATALOGS
            .iter()
            .position(|pack| pack.code.eq_ignore_ascii_case(&tag))
            .or_else(|| {
                CATALOGS.iter().position(|pack| {
                    pack.code
                        .eq_ignore_ascii_case(tag.split('-').next().unwrap_or(&tag))
                })
            })
            .map(Self)
    }
    pub fn key(self) -> &'static str {
        if self.0 == usize::MAX {
            "system"
        } else {
            CATALOGS[self.0].code
        }
    }
    pub fn label(self) -> &'static str {
        if self.0 == usize::MAX {
            tr("locale.system")
        } else {
            CATALOGS[self.0].name
        }
    }
    pub fn activate(self) {
        set_language(self);
    }
    fn resolved(self) -> Self {
        if self.0 != usize::MAX {
            return self;
        }
        for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(name) {
                if value.is_empty() {
                    continue;
                }
                return Self::from_tag(&value)
                    .filter(|lang| lang.0 != usize::MAX)
                    .unwrap_or(Self(SOURCE_INDEX));
            }
        }
        Self::DEFAULT
    }
}
pub fn set_language(language: Language) {
    ACTIVE.store(language.resolved().0, Ordering::Relaxed);
}
pub fn current_language() -> Language {
    Language(ACTIVE.load(Ordering::Relaxed))
}
pub fn formats() -> &'static Formats {
    &CATALOGS[current_language().0].formats
}
fn lookup_in<'a>(
    catalogs: &'a [Catalog],
    start: usize,
    key: &str,
) -> Option<(&'a Catalog, &'a Message)> {
    let mut index = Some(start);
    while let Some(i) = index {
        let pack = &catalogs[i];
        if let Ok(pos) = pack.messages.binary_search_by_key(&key, |entry| entry.0) {
            return Some((pack, &pack.messages[pos].1));
        }
        index = pack.fallback;
    }
    None
}
fn lookup(language: Language, key: &str) -> Option<(&'static Catalog, &'static Message)> {
    lookup_in(CATALOGS, language.resolved().0, key)
}
pub fn tr_for(language: Language, key: &'static str) -> &'static str {
    match lookup(language, key) {
        Some((_, Message::Text(text))) => text,
        Some((_, Message::Plural { other, .. })) => other,
        None => key,
    }
}
pub fn tr(key: &'static str) -> &'static str {
    tr_for(current_language(), key)
}
pub fn translated_error(code: &str) -> Option<&'static str> {
    match lookup(current_language(), &format!("errors.server.{code}")) {
        Some((_, Message::Text(text))) => Some(text),
        _ => None,
    }
}
fn substitute(template: &str, args: &[(&str, String)]) -> String {
    let mut output = String::with_capacity(template.len() + 32);
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                output.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                output.push('}');
            }
            '{' => {
                let name = chars.by_ref().take_while(|c| *c != '}').collect::<String>();
                if let Some((_, value)) = args.iter().find(|(key, _)| *key == name) {
                    output.push_str(value);
                } else {
                    output.push('{');
                    output.push_str(&name);
                    output.push('}');
                }
            }
            c => output.push(c),
        }
    }
    output
}
pub fn message_for(language: Language, key: &'static str, args: &[(&str, String)]) -> String {
    substitute(tr_for(language, key), args)
}
pub fn message(key: &'static str, args: &[(&str, String)]) -> String {
    message_for(current_language(), key, args)
}
fn plural_template<'a>(rule: &str, message: &'a Message, count: u64) -> &'a str {
    match message {
        Message::Text(text) => text,
        Message::Plural {
            one,
            few,
            many,
            other,
        } => match plural_form(rule, count) {
            "one" => one.unwrap_or(other),
            "few" => few.unwrap_or(other),
            "many" => many.unwrap_or(other),
            _ => other,
        },
    }
}
fn plural_form(rule: &str, count: u64) -> &'static str {
    match rule {
        "ru" if count % 10 == 1 && count % 100 != 11 => "one",
        "ru" if (2..=4).contains(&(count % 10)) && !(12..=14).contains(&(count % 100)) => "few",
        "ru" => "many",
        "one_other" if count == 1 => "one",
        _ => "other",
    }
}
pub fn plural_for(
    language: Language,
    key: &'static str,
    count: u64,
    args: &[(&str, String)],
) -> String {
    let language = language.resolved();
    let template = match lookup(language, key) {
        Some((catalog, message)) => plural_template(catalog.rule, message, count),
        _ => tr_for(language, key),
    };
    let mut args = args.to_vec();
    args.retain(|(name, _)| *name != "count");
    args.push(("count", number_for(language, count)));
    substitute(template, &args)
}
pub fn plural(key: &'static str, count: u64) -> String {
    plural_for(current_language(), key, count, &[])
}
fn grouped(raw: &str, separator: &str) -> String {
    let mut out = String::with_capacity(raw.len() + raw.len() / 3 * separator.len());
    for (i, c) in raw.chars().enumerate() {
        if i > 0 && (raw.len() - i) % 3 == 0 {
            out.push_str(separator);
        }
        out.push(c);
    }
    out
}
pub fn number_for(language: Language, value: u64) -> String {
    grouped(
        &value.to_string(),
        CATALOGS[language.resolved().0].formats.group_separator,
    )
}
pub fn number(value: u64) -> String {
    number_for(current_language(), value)
}
pub fn decimal_for(language: Language, value: f64, precision: usize) -> String {
    if !value.is_finite() {
        return "—".into();
    }
    let text = format!("{:.*}", precision.min(6), value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let format = &CATALOGS[language.resolved().0].formats;
    let mut out = if value.is_sign_negative() {
        "-".to_owned()
    } else {
        String::new()
    };
    out.push_str(&grouped(whole, format.group_separator));
    if !fraction.is_empty() {
        out.push_str(format.decimal_separator);
        out.push_str(fraction);
    }
    out
}
pub fn decimal(value: f64, precision: usize) -> String {
    decimal_for(current_language(), value, precision)
}
#[macro_export]
macro_rules! tf {
    ($key:literal $(,$name:ident=$value:expr)* $(,)?) => {
        $crate::locale::message($key,&[$((stringify!($name),std::string::ToString::to_string(&$value))),*])
    };
}

/// Keeps application-owned status messages translatable until they are drawn.
/// Raw server diagnostics and user-generated text remain unchanged.
#[derive(Clone, Debug, Default)]
pub struct Text {
    key: Option<&'static str>,
    raw: String,
    args: Vec<(&'static str, String)>,
}
impl Text {
    pub fn key(key: &'static str) -> Self {
        Self {
            key: Some(key),
            ..Self::default()
        }
    }
    pub fn with(key: &'static str, args: Vec<(&'static str, String)>) -> Self {
        Self {
            key: Some(key),
            args,
            ..Self::default()
        }
    }
    pub fn render(&self) -> String {
        match self.key {
            Some(key) => message(key, &self.args),
            None => self.raw.clone(),
        }
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn is_empty(&self) -> bool {
        self.key.is_none() && self.raw.is_empty()
    }
}
impl From<String> for Text {
    fn from(raw: String) -> Self {
        Self {
            raw,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn language(tag: &str) -> Language {
        Language::from_tag(tag).unwrap()
    }
    #[test]
    fn catalogs_are_sorted_and_complete() {
        let source = &CATALOGS[SOURCE_INDEX];
        for catalog in CATALOGS {
            assert!(catalog
                .messages
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0));
            for (key, _) in source.messages {
                assert!(
                    lookup_in(
                        CATALOGS,
                        CATALOGS
                            .iter()
                            .position(|item| std::ptr::eq(item, catalog))
                            .unwrap(),
                        key
                    )
                    .is_some(),
                    "{key}"
                );
            }
        }
    }
    #[test]
    fn tags_and_saved_preferences_remain_compatible() {
        assert_eq!(language("ru_RU.UTF-8"), language("ru"));
        assert_eq!(language("EN-us"), language("en"));
        assert_eq!(language("system").key(), "system");
        assert!(Language::from_tag("unknown").is_none());
        for language in Language::ALL {
            assert_eq!(Language::from_tag(language.key()), Some(*language));
        }
    }
    #[test]
    fn placeholders_reorder_escape_and_never_reinterpret_values() {
        assert_eq!(
            substitute(
                "{b} {{label}} {a}",
                &[("a", "{b}".into()), ("b", "two".into())]
            ),
            "two {label} {b}"
        );
        assert_eq!(substitute("{missing}", &[]), "{missing}");
        assert_eq!(
            message_for(
                language("en"),
                "profiles.joined_server_on",
                &[("date", "11/08/2026".into())]
            ),
            "Joined server on 11/08/2026"
        );
        assert_eq!(tr_for(language("ru"), "missing.key"), "missing.key");
    }
    #[test]
    fn integer_plurals_cover_teens_and_last_digits() {
        for (count, form) in [
            (0, "many"),
            (1, "one"),
            (2, "few"),
            (5, "many"),
            (11, "many"),
            (12, "many"),
            (14, "many"),
            (21, "one"),
            (22, "few"),
            (25, "many"),
            (101, "one"),
            (111, "many"),
        ] {
            assert_eq!(plural_form("ru", count), form);
        }
        assert_eq!(
            plural_for(language("ru"), "messages.new_messages", 21, &[]),
            "21 новое сообщение"
        );
        assert_eq!(
            plural_for(language("en"), "messages.new_messages", 1, &[]),
            "1 new message"
        );
        assert_eq!(
            plural_for(language("en"), "messages.new_messages", 2, &[]),
            "2 new messages"
        );
        assert_eq!(plural_form("other", 1), "other");
    }
    #[test]
    fn fallback_uses_the_translations_plural_rule() {
        let packs = [
            Catalog {
                code: "partial",
                name: "Partial",
                fallback: Some(1),
                rule: "ru",
                formats: CATALOGS[0].formats,
                messages: &[],
            },
            Catalog {
                code: "en",
                name: "English",
                fallback: None,
                rule: "one_other",
                formats: CATALOGS[0].formats,
                messages: &[(
                    "sample.items",
                    Message::Plural {
                        one: Some("{count} item"),
                        few: None,
                        many: None,
                        other: "{count} items",
                    },
                )],
            },
        ];
        let (origin, message) = lookup_in(&packs, 0, "sample.items").unwrap();
        assert_eq!(plural_template(origin.rule, message, 21), "{count} items");
        assert_eq!(plural_template(origin.rule, message, 1), "{count} item");
        assert!(lookup_in(&packs, 0, "missing.key").is_none());
    }
    #[test]
    fn numbers_use_catalog_separators() {
        assert_eq!(number_for(language("en"), 1234567), "1,234,567");
        assert_eq!(
            number_for(language("ru"), 1234567),
            "1\u{202f}234\u{202f}567"
        );
        assert_eq!(decimal_for(language("en"), -1234.5, 2), "-1,234.50");
        assert_eq!(decimal_for(language("ru"), 1234.5, 2), "1\u{202f}234,50");
        assert_eq!(decimal_for(language("ru"), f64::NAN, 2), "—");
    }
}
