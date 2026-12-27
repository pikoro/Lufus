//! Pure-Rust GNU gettext `.po` catalog loader reusing Rufus 4.16's 38 translation files
//! bundled under `resources/loc/po/*.po`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct Catalog {
    entries: HashMap<String, String>,
}

impl Catalog {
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
                    entries.insert(k, v);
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
        Self { entries }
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
        let po_path = res.join("loc/po/de_DE.po");
        if po_path.is_file() {
            let cat = Catalog::from_po_file(&po_path).unwrap();
            assert!(cat.len() > 100, "expected >100 translations, got {}", cat.len());
        }
    }
}
