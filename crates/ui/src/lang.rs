//! Interface language. The English text is the key, so a missing translation shows English, never a code.
//! Only the interface's own words pass through here; names of files, folders, apps and windows never do.

use crate::locale::{RU, VI};
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use theme::Language;
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::core::{PCWSTR, w};

static LANGUAGE: RwLock<Language> = RwLock::new(Language::English);

/// `Look::current` calls this whenever the settings were read.
pub fn set(l: Language) {
    let language = match l {
        Language::Auto => {
            let primary = unsafe { GetUserDefaultUILanguage() } & 0x3FF;

            match primary {
                0x2A => Language::Vietnamese,
                0x19 => Language::Russian,
                _ => Language::English,
            }
        }
        language => language,
    };

    *LANGUAGE.write().unwrap() = language;
}

pub fn current_language() -> Language {
    *LANGUAGE.read().unwrap()
}

fn table(language: Language) -> &'static HashMap<&'static str, &'static str> {
    static EMPTY_TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    static VI_TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    static RU_TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

    match language {
        Language::Russian => RU_TABLE.get_or_init(|| RU.iter().copied().collect()),
        Language::Vietnamese => VI_TABLE.get_or_init(|| VI.iter().copied().collect()),
        Language::Auto | Language::English => EMPTY_TABLE.get_or_init(HashMap::new),
    }
}

pub fn t(s: &'static str) -> &'static str {
    let language = current_language();
    if language == Language::English {
        return s;
    }

    table(language).get(s).copied().unwrap_or(s)
}

/// For text of ours that was stored, such as the label of a pinned Vitrine app.
pub fn own(s: &str) -> &str {
    let language = current_language();
    if language == Language::English {
        return s;
    }

    table(language).get(s).copied().unwrap_or(s)
}

/// Fills each `{}` of the translated text in turn.
pub fn fill(s: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let mut parts = t(s).split("{}");
    let mut out = parts.next().unwrap_or_default().to_string();
    for (i, p) in parts.enumerate() {
        if let Some(a) = args.get(i) {
            out += &a.to_string();
        }
        out += p;
    }
    out
}

pub fn vietnamese() -> bool {
    current_language() == Language::Vietnamese
}

/// Locale for dates: the user's own unless the interface language was chosen to be different.
pub fn locale() -> PCWSTR {
    match current_language() {
        Language::Vietnamese => w!("vi-VN"),
        Language::Russian => w!("ru-RU"),
        Language::English => w!("en-US"),
        _ => PCWSTR::null(),
    }
}

pub fn translated(language: Language, s: &str) -> bool {
    table(language).contains_key(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_is_consistent() {
        for language in Language::ALL {
            let entries = match language {
                Language::Vietnamese => VI,
                Language::Russian => RU,
                Language::Auto | Language::English => continue,
            };

            assert_eq!(table(language).len(), entries.len(), "duplicate key in {language:?}");

            for &(key, value) in entries {
                assert_eq!(key.matches("{}").count(), value.matches("{}").count(), "{language:?}: {key}");
                assert_eq!(key.matches('\t').count(), value.matches('\t').count(), "{language:?}: {key}");
                assert!(!value.is_empty(), "{language:?}: {key}");
            }
        }
    }

    #[test]
    fn fills_in_order() {
        assert_eq!(fill("{} free of {}", &[&"1 GB", &"2 GB"]), "1 GB free of 2 GB");
        assert_eq!(fill("“{}” already exists here", &[&"a{}b"]), "“a{}b” already exists here");
        assert_eq!(own("holiday.jpg"), "holiday.jpg");
    }
}
