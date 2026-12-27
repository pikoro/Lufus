//! FreeDOS 1.4 deployment and Linux->DOS locale mapping (ported from Rufus `dos.c` & `dos_locale.c`).

use lufus_core::Result;
use std::fs;
use std::path::Path;

/// Mapping from a 2-letter POSIX language/keymap code to FreeDOS `KEYB` layout,
/// codepage, `KEYB*.SYS`, and `EGA*.CPX`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DosLocaleConfig {
    pub keyb_layout: &'static str,
    pub codepage: u16,
    pub ega_cpx: &'static str,
    pub keyb_sys: &'static str,
}

/// Detect an appropriate FreeDOS keyboard/codepage layout from Linux `LANG` / `LC_ALL`.
pub fn detect_dos_locale_from_env() -> Option<DosLocaleConfig> {
    let lang = std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LANG"))
        .ok()?;
    dos_locale_for_lang(&lang)
}

/// Map a POSIX locale tag (e.g. `"de_DE.UTF-8"`, `"fr_FR.UTF-8"`, `"ja_JP.UTF-8"`) to FreeDOS config.
pub fn dos_locale_for_lang(lang: &str) -> Option<DosLocaleConfig> {
    let prefix = lang.split(['_', '.', '@']).next()?.to_ascii_lowercase();
    match prefix.as_str() {
        "en" => None, // Default US English needs no KEYB/DISPLAY overhead
        "de" => Some(DosLocaleConfig {
            keyb_layout: "GR",
            codepage: 858,
            ega_cpx: "EGA.CPX",
            keyb_sys: "KEYBOARD.SYS",
        }),
        "fr" => Some(DosLocaleConfig {
            keyb_layout: "FR",
            codepage: 858,
            ega_cpx: "EGA.CPX",
            keyb_sys: "KEYBOARD.SYS",
        }),
        "es" => Some(DosLocaleConfig {
            keyb_layout: "SP",
            codepage: 858,
            ega_cpx: "EGA.CPX",
            keyb_sys: "KEYBOARD.SYS",
        }),
        "it" => Some(DosLocaleConfig {
            keyb_layout: "IT",
            codepage: 858,
            ega_cpx: "EGA.CPX",
            keyb_sys: "KEYBOARD.SYS",
        }),
        "pt" => Some(DosLocaleConfig {
            keyb_layout: "PO",
            codepage: 858,
            ega_cpx: "EGA.CPX",
            keyb_sys: "KEYBOARD.SYS",
        }),
        "pl" => Some(DosLocaleConfig {
            keyb_layout: "PL",
            codepage: 852,
            ega_cpx: "EGA.CPX",
            keyb_sys: "KEYBOARD.SYS",
        }),
        "ru" => Some(DosLocaleConfig {
            keyb_layout: "RU",
            codepage: 866,
            ega_cpx: "EGA3.CPX",
            keyb_sys: "KEYBRD2.SYS",
        }),
        "nl" => Some(DosLocaleConfig {
            keyb_layout: "NL",
            codepage: 858,
            ega_cpx: "EGA.CPX",
            keyb_sys: "KEYBOARD.SYS",
        }),
        "sv" => Some(DosLocaleConfig {
            keyb_layout: "SV",
            codepage: 858,
            ega_cpx: "EGA.CPX",
            keyb_sys: "KEYBOARD.SYS",
        }),
        _ => None,
    }
}

/// Deploy FreeDOS 1.4 files (`KERNEL.SYS`, `COMMAND.COM`, optional `LOCALE\` + `AUTOEXEC.BAT`)
/// from `resources/freedos/` onto a mounted FAT partition `mount_point`.
pub fn deploy_freedos(
    mount_point: &Path,
    resources_dir: &Path,
    locale: Option<DosLocaleConfig>,
) -> Result<()> {
    let src_dir = resources_dir.join("freedos");
    fs::copy(src_dir.join("KERNEL.SYS"), mount_point.join("KERNEL.SYS"))?;
    fs::copy(src_dir.join("COMMAND.COM"), mount_point.join("COMMAND.COM"))?;

    if let Some(loc) = locale {
        let loc_dir = mount_point.join("LOCALE");
        fs::create_dir_all(&loc_dir)?;
        for name in ["DISPLAY.EXE", "KEYB.EXE", "MODE.COM", loc.ega_cpx, loc.keyb_sys] {
            let src = src_dir.join(name);
            if src.is_file() {
                fs::copy(src, loc_dir.join(name))?;
            }
        }

        let autoexec = format!(
            "@echo off\r\n\
             set PATH=.;\\;\\LOCALE\r\n\
             DISPLAY CON=(EGA,,1)\r\n\
             MODE CON CP PREP=((%u) \\LOCALE\\{ega})\r\n\
             MODE CON CP SEL={cp}\r\n\
             KEYB {layout},{cp},\\LOCALE\\{ksys}\r\n",
            cp = loc.codepage,
            ega = loc.ega_cpx,
            layout = loc.keyb_layout,
            ksys = loc.keyb_sys,
        )
        .replace("%u", &loc.codepage.to_string());

        fs::write(mount_point.join("AUTOEXEC.BAT"), autoexec)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lufus_core::assets::find_resources_dir;

    #[test]
    fn deploys_freedos_with_german_locale() {
        let Some(res) = find_resources_dir() else {
            return;
        };
        let tmp = std::env::temp_dir().join(format!(
            "lufus_freedos_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let loc = dos_locale_for_lang("de_DE.UTF-8");
        assert!(loc.is_some());
        deploy_freedos(&tmp, &res, loc).unwrap();

        assert!(tmp.join("KERNEL.SYS").is_file());
        assert!(tmp.join("COMMAND.COM").is_file());
        assert!(tmp.join("LOCALE/EGA.CPX").is_file());
        assert!(tmp.join("AUTOEXEC.BAT").is_file());

        let autoexec = fs::read_to_string(tmp.join("AUTOEXEC.BAT")).unwrap();
        assert!(autoexec.contains("KEYB GR,858,\\LOCALE\\KEYBOARD.SYS"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
