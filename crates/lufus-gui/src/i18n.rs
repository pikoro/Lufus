//! Pure-Rust GNU gettext `.po` catalog loader reusing all 37 Rufus 4.16 translation files
//! bundled under `resources/loc/po/*.po` (+ `en-US` = 38 supported languages), with automatic
//! Linux system locale detection (`LC_ALL`/`LC_MESSAGES`/`LANG`) and RTL flags.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocaleInfo {
    pub code: &'static str,
    pub flag: &'static str,
    pub display_name: &'static str,
    pub is_rtl: bool,
}

/// All 38 languages bundled from Rufus 4.16 (`en-US` + 37 `.po` files in `resources/loc/po/`).
pub const SUPPORTED_LOCALES: &[LocaleInfo] = &[
    LocaleInfo { code: "en-US", flag: "🇺🇸", display_name: "English (English)", is_rtl: false },
    LocaleInfo { code: "ar-SA", flag: "🇸🇦", display_name: "Arabic (العربية)", is_rtl: true },
    LocaleInfo { code: "bg-BG", flag: "🇧🇬", display_name: "Bulgarian (Български)", is_rtl: false },
    LocaleInfo { code: "zh-CN", flag: "🇨🇳", display_name: "Chinese Simplified (简体中文)", is_rtl: false },
    LocaleInfo { code: "zh-TW", flag: "🇹🇼", display_name: "Chinese Traditional (正體中文)", is_rtl: false },
    LocaleInfo { code: "hr-HR", flag: "🇭🇷", display_name: "Croatian (Hrvatski)", is_rtl: false },
    LocaleInfo { code: "cs-CZ", flag: "🇨🇿", display_name: "Czech (Čeština)", is_rtl: false },
    LocaleInfo { code: "da-DK", flag: "🇩🇰", display_name: "Danish (Dansk)", is_rtl: false },
    LocaleInfo { code: "nl-NL", flag: "🇳🇱", display_name: "Dutch (Nederlands)", is_rtl: false },
    LocaleInfo { code: "fi-FI", flag: "🇫🇮", display_name: "Finnish (Suomi)", is_rtl: false },
    LocaleInfo { code: "fr-FR", flag: "🇫🇷", display_name: "French (Français)", is_rtl: false },
    LocaleInfo { code: "de-DE", flag: "🇩🇪", display_name: "German (Deutsch)", is_rtl: false },
    LocaleInfo { code: "el-GR", flag: "🇬🇷", display_name: "Greek (Ελληνικά)", is_rtl: false },
    LocaleInfo { code: "he-IL", flag: "🇮🇱", display_name: "Hebrew (עברית)", is_rtl: true },
    LocaleInfo { code: "hu-HU", flag: "🇭🇺", display_name: "Hungarian (Magyar)", is_rtl: false },
    LocaleInfo { code: "id-ID", flag: "🇮🇩", display_name: "Indonesian (Bahasa Indonesia)", is_rtl: false },
    LocaleInfo { code: "it-IT", flag: "🇮🇹", display_name: "Italian (Italiano)", is_rtl: false },
    LocaleInfo { code: "ja-JP", flag: "🇯🇵", display_name: "Japanese (日本語)", is_rtl: false },
    LocaleInfo { code: "ko-KR", flag: "🇰🇷", display_name: "Korean (한국어)", is_rtl: false },
    LocaleInfo { code: "lv-LV", flag: "🇱🇻", display_name: "Latvian (Latviešu)", is_rtl: false },
    LocaleInfo { code: "lt-LT", flag: "🇱🇹", display_name: "Lithuanian (Lietuvių)", is_rtl: false },
    LocaleInfo { code: "ms-MY", flag: "🇲🇾", display_name: "Malay (Bahasa Malaysia)", is_rtl: false },
    LocaleInfo { code: "nb-NO", flag: "🇳🇴", display_name: "Norwegian (Norsk)", is_rtl: false },
    LocaleInfo { code: "fa-IR", flag: "🇮🇷", display_name: "Persian (پارسی)", is_rtl: true },
    LocaleInfo { code: "pl-PL", flag: "🇵🇱", display_name: "Polish (Polski)", is_rtl: false },
    LocaleInfo { code: "pt-BR", flag: "🇧🇷", display_name: "Portuguese Brazilian (Português do Brasil)", is_rtl: false },
    LocaleInfo { code: "pt-PT", flag: "🇵🇹", display_name: "Portuguese Standard (Português)", is_rtl: false },
    LocaleInfo { code: "ro-RO", flag: "🇷🇴", display_name: "Romanian (Română)", is_rtl: false },
    LocaleInfo { code: "ru-RU", flag: "🇷🇺", display_name: "Russian (Русский)", is_rtl: false },
    LocaleInfo { code: "sr-RS", flag: "🇷🇸", display_name: "Serbian (Srpski)", is_rtl: false },
    LocaleInfo { code: "sk-SK", flag: "🇸🇰", display_name: "Slovak (Slovensky)", is_rtl: false },
    LocaleInfo { code: "sl-SI", flag: "🇸🇮", display_name: "Slovenian (Slovenščina)", is_rtl: false },
    LocaleInfo { code: "es-ES", flag: "🇪🇸", display_name: "Spanish (Español)", is_rtl: false },
    LocaleInfo { code: "sv-SE", flag: "🇸🇪", display_name: "Swedish (Svenska)", is_rtl: false },
    LocaleInfo { code: "th-TH", flag: "🇹🇭", display_name: "Thai (ไทย)", is_rtl: false },
    LocaleInfo { code: "tr-TR", flag: "🇹🇷", display_name: "Turkish (Türkçe)", is_rtl: false },
    LocaleInfo { code: "uk-UA", flag: "🇺🇦", display_name: "Ukrainian (Українська)", is_rtl: false },
    LocaleInfo { code: "vi-VN", flag: "🇻🇳", display_name: "Vietnamese (Tiếng Việt)", is_rtl: false },
];

/// Look up a `LocaleInfo` by code (case-insensitive, accepts `_` or `-` and `.UTF-8` suffix).
pub fn find_locale(tag: &str) -> Option<&'static LocaleInfo> {
    let base = tag.split(['.', '@']).next().unwrap_or(tag).replace('_', "-");
    // 1. Exact match (e.g. `zh-TW`, `pt-BR`, `ja-JP`)
    if let Some(loc) = SUPPORTED_LOCALES
        .iter()
        .find(|l| l.code.eq_ignore_ascii_case(&base))
    {
        return Some(loc);
    }
    // 2. Language-prefix match (e.g. `ja` -> `ja-JP`, `de-AT` -> `de-DE`)
    let lang_prefix = base.split('-').next().unwrap_or("");
    if !lang_prefix.is_empty() {
        if let Some(loc) = SUPPORTED_LOCALES.iter().find(|l| {
            l.code
                .split('-')
                .next()
                .is_some_and(|p| p.eq_ignore_ascii_case(lang_prefix))
        }) {
            return Some(loc);
        }
    }
    None
}

/// Detect the best matching supported locale from Linux `LC_ALL` / `LC_MESSAGES` / `LANG`.
pub fn detect_system_locale() -> &'static LocaleInfo {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            if !val.trim().is_empty() && val != "C" && val != "POSIX" {
                if let Some(loc) = find_locale(&val) {
                    return loc;
                }
            }
        }
    }
    &SUPPORTED_LOCALES[0] // en-US
}

#[derive(Debug, Default, Clone)]
pub struct Catalog {
    pub locale_code: String,
    pub is_rtl: bool,
    entries: HashMap<String, String>,
}

impl Catalog {
    /// Load translations for `locale_code` from `<resources_dir>/loc/po/<locale_code>.po`.
    /// Falls back cleanly to English pass-through for `en-US` or missing files.
    pub fn load_for_locale(locale_code: &str, resources_dir: Option<&Path>) -> Self {
        let info = find_locale(locale_code).unwrap_or(&SUPPORTED_LOCALES[0]);
        if info.code == "en-US" {
            return Self {
                locale_code: info.code.to_string(),
                is_rtl: false,
                entries: HashMap::new(),
            };
        }
        if let Some(res) = resources_dir {
            let po_path = res.join("loc/po").join(format!("{}.po", info.code));
            if let Ok(mut cat) = Self::from_po_file(&po_path) {
                cat.locale_code = info.code.to_string();
                cat.is_rtl = info.is_rtl;
                return cat;
            }
        }
        Self {
            locale_code: info.code.to_string(),
            is_rtl: info.is_rtl,
            entries: HashMap::new(),
        }
    }

    /// Load a `.po` file into memory (maps `msgid` -> `msgstr`).
    pub fn from_po_file(path: &Path) -> std::io::Result<Self> {
        let content = fs::read_to_string(path)?;
        Ok(Self::from_po_str(&content))
    }

    pub fn from_po_str(content: &str) -> Self {
        let mut entries = HashMap::new();
        let mut cur_id: Option<String> = None;
        let mut cur_str: Option<String> = None;
        let mut in_msgstr = false;

        let flush = |entries: &mut HashMap<String, String>,
                     id: &mut Option<String>,
                     val: &mut Option<String>| {
            if let (Some(k), Some(v)) = (id.take(), val.take()) {
                if !k.is_empty() && !v.is_empty() {
                    // Strip Win32 `&` mnemonic prefix if present
                    let clean = v.replace('&', "");
                    entries.insert(k, clean);
                }
            }
        };

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                flush(&mut entries, &mut cur_id, &mut cur_str);
                in_msgstr = false;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("msgid ") {
                flush(&mut entries, &mut cur_id, &mut cur_str);
                cur_id = Some(unquote_po(rest));
                in_msgstr = false;
            } else if let Some(rest) = trimmed.strip_prefix("msgstr ") {
                cur_str = Some(unquote_po(rest));
                in_msgstr = true;
            } else if trimmed.starts_with('"') {
                let piece = unquote_po(trimmed);
                if in_msgstr {
                    if let Some(v) = cur_str.as_mut() {
                        v.push_str(&piece);
                    }
                } else if let Some(k) = cur_id.as_mut() {
                    k.push_str(&piece);
                }
            }
        }
        flush(&mut entries, &mut cur_id, &mut cur_str);
        Self {
            locale_code: String::new(),
            is_rtl: false,
            entries,
        }
    }

    /// Translate `key`, falling back to `key` itself if no translation exists.
    pub fn tr<'a>(&'a self, key: &'a str) -> &'a str {
        self.entries.get(key).map(String::as_str).unwrap_or(key)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn unquote_po(s: &str) -> String {
    let trimmed = s.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(trimmed);
    inner
        .replace("\\n", "\n")
        .replace("\\t", "\t")
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use lufus_core::assets::find_resources_dir;

    #[test]
    fn loads_real_rufus_po_translation_file() {
        let Some(res) = find_resources_dir() else {
            return;
        };
        let cat = Catalog::load_for_locale("ja-JP", Some(&res));
        assert!(cat.len() > 100, "expected >100 translations, got {}", cat.len());
        assert_eq!(cat.tr("Drive Properties"), "ドライブ プロパティ");
        assert_eq!(cat.tr("Format Options"), "フォーマット オプション");
        assert_eq!(cat.tr("Start"), "スタート");
    }

    #[test]
    fn maps_posix_locale_tags_correctly() {
        assert_eq!(find_locale("de_DE.UTF-8").unwrap().code, "de-DE");
        assert_eq!(find_locale("ja_JP.UTF-8").unwrap().code, "ja-JP");
        assert_eq!(find_locale("ar_EG.UTF-8").unwrap().code, "ar-SA");
        assert!(find_locale("ar_EG.UTF-8").unwrap().is_rtl);
    }
}
