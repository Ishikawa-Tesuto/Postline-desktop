//! Translation catalogs are data. This build step discovers languages, validates
//! their contracts and emits immutable, allocation-free lookup tables.
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::PathBuf,
};
fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing string {key}"))
}
fn quote(value: &str) -> String {
    format!("{value:?}")
}
fn placeholders(value: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => name.push(c),
                        None => panic!("unclosed placeholder in {value}"),
                    }
                }
                assert!(
                    !name.is_empty()
                        && name.bytes().enumerate().all(|(i, c)| c == b'_'
                            || c.is_ascii_alphanumeric() && (i > 0 || !c.is_ascii_digit())),
                    "invalid placeholder {name}"
                );
                names.insert(name);
            }
            '}' => panic!("unmatched brace in {value}"),
            _ => {}
        }
    }
    names
}
fn message_args(value: &Value) -> BTreeSet<String> {
    if let Some(text) = value.as_str() {
        assert!(!text.trim().is_empty(), "empty translation");
        return placeholders(text);
    }
    let forms = value
        .as_object()
        .expect("message must be a string or plural object");
    assert!(forms.contains_key("other"), "plural needs other form");
    let mut args = None;
    for (form, value) in forms {
        assert!(
            ["one", "few", "many", "other"].contains(&form.as_str()),
            "unknown plural form {form}"
        );
        let text = value.as_str().expect("plural form must be text");
        assert!(!text.trim().is_empty(), "empty plural translation");
        let names = placeholders(text);
        if let Some(expected) = &args {
            assert_eq!(expected, &names, "plural placeholders differ");
        } else {
            args = Some(names);
        }
    }
    args.unwrap()
}
fn main() {
    println!("cargo:rerun-if-changed=locales");
    let folder = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("locales");
    let mut paths = fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect::<Vec<_>>();
    paths.sort();
    assert!(
        !paths.is_empty() && paths.len() <= 64,
        "expected 1..64 translation catalogs"
    );
    let packs = paths
        .iter()
        .map(|path| {
            println!("cargo:rerun-if-changed={}", path.display());
            let data = fs::read(path).unwrap();
            assert!(data.len() <= 1024 * 1024, "catalog too large");
            serde_json::from_slice::<Value>(&data)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        })
        .collect::<Vec<_>>();
    let mut ids = BTreeMap::new();
    let mut default = None;
    let mut normalized_ids = BTreeSet::new();
    for (i, pack) in packs.iter().enumerate() {
        let id = text(pack, "locale");
        assert!(
            !id.is_empty()
                && id.len() <= 35
                && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "invalid locale tag"
        );
        assert!(!id.eq_ignore_ascii_case("system"), "system is reserved");
        assert!(
            normalized_ids.insert(id.to_ascii_lowercase()),
            "duplicate locale {id}"
        );
        assert!(ids.insert(id, i).is_none(), "duplicate locale {id}");
        assert!(!text(pack, "nativeName").is_empty());
        assert!(
            ["ru", "one_other", "other"].contains(&text(pack, "pluralRule")),
            "unsupported integer plural rule"
        );
        if pack["default"] == true {
            assert!(default.replace(i).is_none(), "more than one default locale");
        }
    }
    let base = *ids.get("en").expect("English source catalog is required");
    let default = default.expect("one locale must declare default=true");
    let source = packs[base]["messages"]
        .as_object()
        .expect("missing messages");
    let contracts = source
        .iter()
        .map(|(key, value)| {
            assert!(
                key.contains('.')
                    && key.bytes().all(|c| c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || c == b'.'
                        || c == b'_'),
                "invalid key {key}"
            );
            (key.as_str(), message_args(value))
        })
        .collect::<BTreeMap<_, _>>();
    let mut output =
        String::from("// Generated from core/locales/*.json; edit catalogs, not this table.\n");
    output.push_str(&format!("impl Language {{pub const DEFAULT:Self=Self({default});pub const ALL:&'static[Self]=&[Self(usize::MAX),{}];}}\nconst SOURCE_INDEX:usize={base};\nconst CATALOGS:&[Catalog]=&[",(0..packs.len()).map(|i|format!("Self({i})")).collect::<Vec<_>>().join(",")));
    for (i, pack) in packs.iter().enumerate() {
        let id = text(pack, "locale");
        let messages = pack["messages"].as_object().expect("missing messages");
        if pack["required"] == true {
            assert_eq!(
                messages.keys().collect::<BTreeSet<_>>(),
                source.keys().collect(),
                "incomplete required locale {id}"
            );
        }
        for (key, value) in messages {
            let expected = contracts
                .get(key.as_str())
                .unwrap_or_else(|| panic!("unknown translation key {key} in {id}"));
            assert_eq!(
                &message_args(value),
                expected,
                "placeholder mismatch: {id}:{key}"
            );
            if value.is_object() {
                assert!(source[key].is_object(), "plural/text mismatch: {key}");
                if text(pack, "pluralRule") == "ru" {
                    for form in ["one", "few", "many", "other"] {
                        assert!(
                            value.get(form).is_some(),
                            "Russian plural {key} needs {form}"
                        );
                    }
                }
            } else {
                assert!(source[key].is_string(), "text/plural mismatch: {key}");
            }
        }
        let fallback = pack.get("fallback").and_then(Value::as_str).map(|id| {
            *ids.get(id)
                .unwrap_or_else(|| panic!("unknown fallback {id}"))
        });
        assert!(
            i == base || fallback.is_some(),
            "non-source locales need a fallback"
        );
        let mut seen = BTreeSet::new();
        let mut current = Some(i);
        while let Some(index) = current {
            assert!(seen.insert(index), "locale fallback cycle");
            current = packs[index]
                .get("fallback")
                .and_then(Value::as_str)
                .map(|id| ids[id]);
        }
        output.push_str(&format!(
            "Catalog{{code:{},name:{},fallback:{},rule:{},formats:Formats{{",
            quote(id),
            quote(text(pack, "nativeName")),
            fallback
                .map(|i| format!("Some({i})"))
                .unwrap_or("None".into()),
            quote(text(pack, "pluralRule"))
        ));
        for (field, key) in [
            ("date", "date"),
            ("short_date", "shortDate"),
            ("date_time", "dateTime"),
            ("short_date_time", "shortDateTime"),
            ("message_date_time", "messageDateTime"),
            ("time", "time"),
            ("group_separator", "groupSeparator"),
            ("decimal_separator", "decimalSeparator"),
        ] {
            let pattern = text(&pack["formats"], key);
            assert!(pattern.chars().count() <= 80, "format is too long");
            if !key.ends_with("Separator") {
                let mut chars = pattern.chars();
                while let Some(c) = chars.next() {
                    if c == '%' {
                        assert!(
                            matches!(
                                chars.next(),
                                Some(
                                    'd' | 'm' | 'Y' | 'H' | 'M' | 'S' | 'I' | 'p' | '%' | 'F' | 'R'
                                )
                            ),
                            "unsupported date directive in {id}: {pattern}"
                        );
                    }
                }
            }
            output.push_str(&format!("{field}:{},", quote(pattern)));
        }
        output.push_str("},messages:&[");
        for (key, value) in messages.iter().collect::<BTreeMap<_, _>>() {
            let message = if let Some(value) = value.as_str() {
                format!("Message::Text({})", quote(value))
            } else {
                format!(
                    "Message::Plural{{one:{},few:{},many:{},other:{}}}",
                    ["one", "few", "many"].map(|form| value
                        .get(form)
                        .and_then(Value::as_str)
                        .map(|s| format!("Some({})", quote(s)))
                        .unwrap_or("None".into()))[0],
                    ["one", "few", "many"].map(|form| value
                        .get(form)
                        .and_then(Value::as_str)
                        .map(|s| format!("Some({})", quote(s)))
                        .unwrap_or("None".into()))[1],
                    ["one", "few", "many"].map(|form| value
                        .get(form)
                        .and_then(Value::as_str)
                        .map(|s| format!("Some({})", quote(s)))
                        .unwrap_or("None".into()))[2],
                    quote(value["other"].as_str().unwrap())
                )
            };
            output.push_str(&format!("({},{}),", quote(key), message));
        }
        output.push_str("]},");
    }
    output.push_str("];\n");
    fs::write(
        PathBuf::from(env::var("OUT_DIR").unwrap()).join("catalogs.rs"),
        output,
    )
    .unwrap();
}
