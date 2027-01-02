//! Message catalog and runtime locale for the desktop UI.
//!
//! Each locale is a flat JSON object stored next to the crate
//! (`locales/<tag>.json`). Messages use semantic keys with optional
//! `{name}` placeholders; [`tf`] interpolates them. A key missing from the
//! active locale falls back to English, and a key missing everywhere returns
//! the key itself so the gap is visible in the UI instead of panicking.
//!
//! The active locale is thread-local: the GPUI UI thread owns the visible
//! language, while tests running on separate threads cannot disturb each
//! other. Persistence of the user's choice (`ui.locale`) is owned by the
//! desktop app, not by this module.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Locale {
    En,
    ZhCn,
    Ja,
    Ko,
}

impl Locale {
    /// All locales offered by the language switcher, in the order shown.
    pub const ALL: [Locale; 4] = [Locale::En, Locale::ZhCn, Locale::Ja, Locale::Ko];

    /// Stable BCP-47-like tag stored in preferences and used in file names.
    pub const fn tag(self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::ZhCn => "zh-CN",
            Locale::Ja => "ja",
            Locale::Ko => "ko",
        }
    }

    /// Endonym shown in the language switcher.
    pub const fn native_name(self) -> &'static str {
        match self {
            Locale::En => "English",
            Locale::ZhCn => "简体中文",
            Locale::Ja => "日本語",
            Locale::Ko => "한국어",
        }
    }

    /// Parses a stored tag or a platform locale identifier. Tags are compared
    /// on their primary language plus optional region, case-insensitively.
    pub fn from_tag(tag: &str) -> Option<Self> {
        parse_locale(tag)
    }
}

fn parse_locale(raw: &str) -> Option<Locale> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // `zh_CN.UTF-8@variant`, `ja-JP`, `en_US`, ... -> normalized primary tag.
    let cleaned = raw
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .replace('_', "-")
        .to_ascii_lowercase();
    let primary = cleaned.split('-').next().unwrap_or("");
    match primary {
        "en" => Some(Locale::En),
        "zh" => {
            // Only Simplified Chinese is in the catalog. Do not silently show it
            // for a Traditional Chinese platform locale.
            if ["tw", "hk", "mo", "hant"]
                .iter()
                .any(|marker| cleaned.contains(marker))
            {
                None
            } else {
                Some(Locale::ZhCn)
            }
        }
        "ja" => Some(Locale::Ja),
        "ko" => Some(Locale::Ko),
        _ => None,
    }
}

/// Detects a locale from the conventional POSIX locale environment variables.
/// Platforms without these variables (for example a default Windows profile
/// before the user picks a language) fall back to English; the persisted
/// choice always wins once a language has been selected in the app.
pub fn detect_system_locale() -> Locale {
    for name in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
        if let Ok(value) = std::env::var(name)
            && let Some(locale) = parse_locale(&value)
        {
            return locale;
        }
    }
    Locale::En
}

thread_local! {
    static CURRENT_LOCALE: Cell<Locale> = const { Cell::new(Locale::En) };
}

pub fn current_locale() -> Locale {
    CURRENT_LOCALE.with(Cell::get)
}

pub fn set_locale(locale: Locale) {
    CURRENT_LOCALE.with(|current| current.set(locale));
}

struct Catalog {
    messages: HashMap<String, String>,
}

fn parse_catalog(json: &str) -> Catalog {
    let value: serde_json::Value =
        serde_json::from_str(json).expect("locale catalog must be valid JSON");
    let object = value
        .as_object()
        .expect("locale catalog must be a flat JSON object");
    let messages = object
        .iter()
        .map(|(key, value)| {
            let message = value
                .as_str()
                .unwrap_or_else(|| panic!("message `{key}` must be a string"));
            (key.clone(), message.to_owned())
        })
        .collect();
    Catalog { messages }
}

fn english_catalog() -> &'static Catalog {
    static ENGLISH: OnceLock<Catalog> = OnceLock::new();
    ENGLISH.get_or_init(|| parse_catalog(include_str!("../locales/en.json")))
}

fn catalog(locale: Locale) -> &'static Catalog {
    static ZH_CN: OnceLock<Catalog> = OnceLock::new();
    static JA: OnceLock<Catalog> = OnceLock::new();
    static KO: OnceLock<Catalog> = OnceLock::new();
    match locale {
        Locale::En => english_catalog(),
        Locale::ZhCn => ZH_CN.get_or_init(|| parse_catalog(include_str!("../locales/zh-CN.json"))),
        Locale::Ja => JA.get_or_init(|| parse_catalog(include_str!("../locales/ja.json"))),
        Locale::Ko => KO.get_or_init(|| parse_catalog(include_str!("../locales/ko.json"))),
    }
}

/// Looks up `key` for `locale`, falling back to English and finally to the key.
pub fn t_for(locale: Locale, key: &'static str) -> &'static str {
    let active = catalog(locale);
    if let Some(message) = active.messages.get(key) {
        return message.as_str();
    }
    if locale != Locale::En
        && let Some(message) = english_catalog().messages.get(key)
    {
        return message.as_str();
    }
    key
}

/// Translates `key` in the current UI locale.
pub fn t(key: &'static str) -> &'static str {
    t_for(current_locale(), key)
}

/// Translates `key` and replaces `{name}` placeholders with the supplied
/// values. Unknown placeholders are left untouched; missing argument names
/// therefore surface as `{name}` instead of silently disappearing.
pub fn tf_for(locale: Locale, key: &'static str, args: &[(&str, &str)]) -> String {
    let mut message = t_for(locale, key).to_owned();
    for (name, value) in args {
        message = message.replace(&format!("{{{name}}}"), value);
    }
    message
}

/// [`tf_for`] in the current UI locale.
pub fn tf(key: &'static str, args: &[(&str, &str)]) -> String {
    tf_for(current_locale(), key, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn placeholders(message: &str) -> BTreeSet<&str> {
        let mut found = BTreeSet::new();
        let mut rest = message;
        while let Some(start) = rest.find('{') {
            rest = &rest[start + 1..];
            let Some(end) = rest.find('}') else {
                break;
            };
            found.insert(&rest[..end]);
            rest = &rest[end + 1..];
        }
        found
    }

    #[test]
    fn every_catalog_has_the_english_key_set_and_matching_placeholders() {
        let english = &english_catalog().messages;
        assert!(!english.is_empty(), "the English catalog must not be empty");
        for locale in Locale::ALL {
            let messages = &catalog(locale).messages;
            let missing: Vec<&String> = english
                .keys()
                .filter(|key| !messages.contains_key(*key))
                .collect();
            let extra: Vec<&String> = messages
                .keys()
                .filter(|key| !english.contains_key(*key))
                .collect();
            assert!(
                missing.is_empty() && extra.is_empty(),
                "{locale:?} key mismatch: missing={missing:?} extra={extra:?}"
            );
            for (key, source) in english {
                let translated = &messages[key];
                assert!(
                    !translated.trim().is_empty(),
                    "{locale:?} has an empty message for `{key}`"
                );
                assert_eq!(
                    placeholders(source),
                    placeholders(translated),
                    "{locale:?} changed the placeholders for `{key}`"
                );
            }
        }
    }

    #[test]
    fn locale_tags_round_trip_and_platform_spellings_are_accepted() {
        for locale in Locale::ALL {
            assert_eq!(Locale::from_tag(locale.tag()), Some(locale));
            assert_eq!(
                Locale::from_tag(&locale.tag().to_ascii_uppercase()),
                Some(locale)
            );
        }
        assert_eq!(Locale::from_tag("zh_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("zh-Hans"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("zh_TW"), None);
        assert_eq!(Locale::from_tag("zh-Hant-HK"), None);
        assert_eq!(Locale::from_tag("ja-JP"), Some(Locale::Ja));
        assert_eq!(Locale::from_tag("ko_KR"), Some(Locale::Ko));
        assert_eq!(Locale::from_tag("en_US.UTF-8"), Some(Locale::En));
        assert_eq!(Locale::from_tag("fr_FR"), None);
        assert_eq!(Locale::from_tag("C"), None);
        assert_eq!(Locale::from_tag(""), None);
    }

    #[test]
    fn interpolation_replaces_known_placeholders_and_keeps_unknown_ones() {
        assert_eq!(
            tf_for(
                Locale::ZhCn,
                "switcher.item",
                &[("title", "笔记"), ("path", "D:/notes")]
            ),
            "切换到仓库：笔记 — D:/notes"
        );
        assert_eq!(
            tf_for(Locale::En, "diff.lines_selected", &[("count", "3")]),
            "3 line(s) selected"
        );
        assert_eq!(
            tf_for(Locale::En, "diff.lines_selected", &[]),
            "{count} line(s) selected"
        );
    }
}
