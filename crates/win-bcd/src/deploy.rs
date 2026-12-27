//! Native Linux `bcdboot` boot-file copier & BCD generator.
//!
//! Mirrors Microsoft `bcdboot.exe <win_dir> /f <UEFI|BIOS|ALL> /s <esp> [/bootex] [/offline]`.

use crate::bcd::{BcdPartitionLocator, BcdStore};
use crate::FirmwareTarget;
use lufus_core::{LufusError, Result};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct BcdBootOptions {
    /// Path to the Windows directory (e.g. `/mnt/wtg/Windows`).
    pub windows_dir: PathBuf,
    /// Mount point of the EFI / System partition (e.g. `/mnt/esp`).
    pub system_mount: PathBuf,
    /// Target firmware (`Uefi`, `Bios`, or `All`).
    pub firmware: FirmwareTarget,
    /// Use Windows UEFI CA 2023 `EFI_EX` / `Fonts_EX` files when available.
    pub bootex: bool,
    /// Partition locator for the OS volume (encoded into `{default}` `osdevice` / `device`).
    pub os_locator: BcdPartitionLocator,
    /// Partition locator for the boot/ESP volume (defaults to `BootDevice`).
    pub boot_locator: BcdPartitionLocator,
    /// OS description shown in Windows Boot Manager.
    pub description: String,
    /// Preferred locale (default `"en-US"`).
    pub locale: String,
}

#[derive(Debug, Clone, Default)]
pub struct BcdBootResult {
    pub files_copied: usize,
    pub uefi_bcd_path: Option<PathBuf>,
    pub bios_bcd_path: Option<PathBuf>,
}

/// Deploy Windows UEFI and/or BIOS boot files from `opts.windows_dir` onto `opts.system_mount`
/// and generate fresh BCD store(s).
pub fn run_bcdboot(opts: &BcdBootOptions) -> Result<BcdBootResult> {
    if !opts.windows_dir.is_dir() {
        return Err(LufusError::InvalidArgument(format!(
            "Windows directory not found: {}",
            opts.windows_dir.display()
        )));
    }
    if !opts.system_mount.is_dir() {
        return Err(LufusError::InvalidArgument(format!(
            "System/ESP mount point not found: {}",
            opts.system_mount.display()
        )));
    }

    let mut result = BcdBootResult::default();
    let boot_src = find_case_insensitive(&opts.windows_dir, "Boot").ok_or_else(|| {
        LufusError::InvalidArgument(format!(
            "missing Boot/ directory under {}",
            opts.windows_dir.display()
        ))
    })?;

    // 1. UEFI boot deployment
    if matches!(opts.firmware, FirmwareTarget::Uefi | FirmwareTarget::All) {
        let efi_src = if opts.bootex {
            find_case_insensitive(&boot_src, "EFI_EX")
                .or_else(|| find_case_insensitive(&boot_src, "EFI"))
        } else {
            find_case_insensitive(&boot_src, "EFI")
        }
        .ok_or_else(|| {
            LufusError::InvalidArgument(format!("missing Boot/EFI under {}", boot_src.display()))
        })?;

        let ms_boot_dst = opts.system_mount.join("EFI/Microsoft/Boot");
        let efi_boot_dst = opts.system_mount.join("EFI/Boot");
        fs::create_dir_all(&ms_boot_dst)?;
        fs::create_dir_all(&efi_boot_dst)?;

        result.files_copied += copy_dir_recursive(&efi_src, &ms_boot_dst, opts.bootex)?;

        // Copy Fonts (prefer Fonts_EX if bootex)
        if let Some(fonts_src) = if opts.bootex {
            find_case_insensitive(&boot_src, "Fonts_EX")
                .or_else(|| find_case_insensitive(&boot_src, "Fonts"))
        } else {
            find_case_insensitive(&boot_src, "Fonts")
        } {
            let fonts_dst = ms_boot_dst.join("Fonts");
            fs::create_dir_all(&fonts_dst)?;
            result.files_copied += copy_dir_recursive(&fonts_src, &fonts_dst, opts.bootex)?;
        }

        // Copy Resources
        if let Some(res_src) = find_case_insensitive(&boot_src, "Resources") {
            let res_dst = ms_boot_dst.join("Resources");
            fs::create_dir_all(&res_dst)?;
            result.files_copied += copy_dir_recursive(&res_src, &res_dst, false)?;
        }

        // Copy `bootmgfw.efi` -> `EFI/Boot/boot<arch>.efi` (removable media fallback loader)
        if let Some(bootmgfw) = find_case_insensitive(&ms_boot_dst, "bootmgfw.efi") {
            let fallback_name = detect_efi_fallback_name(&bootmgfw);
            fs::copy(&bootmgfw, efi_boot_dst.join(fallback_name))?;
            result.files_copied += 1;
        }

        // Generate UEFI BCD store
        let mut store = BcdStore::create_for_windows(
            true,
            opts.boot_locator,
            opts.os_locator,
            &opts.description,
            &opts.locale,
        );
        let bcd_path = ms_boot_dst.join("BCD");
        store.save(&bcd_path)?;
        result.uefi_bcd_path = Some(bcd_path);
    }

    // 2. Legacy BIOS (PCAT) boot deployment
    if matches!(opts.firmware, FirmwareTarget::Bios | FirmwareTarget::All) {
        if let Some(pcat_src) = find_case_insensitive(&boot_src, "PCAT") {
            let bios_boot_dst = opts.system_mount.join("Boot");
            fs::create_dir_all(&bios_boot_dst)?;
            if let Some(bootmgr) = find_case_insensitive(&pcat_src, "bootmgr") {
                fs::copy(&bootmgr, opts.system_mount.join("bootmgr"))?;
                result.files_copied += 1;
            }
            result.files_copied += copy_dir_recursive(&pcat_src, &bios_boot_dst, false)?;

            let mut store = BcdStore::create_for_windows(
                false,
                opts.boot_locator,
                opts.os_locator,
                &opts.description,
                &opts.locale,
            );
            let bcd_path = bios_boot_dst.join("BCD");
            store.save(&bcd_path)?;
            result.bios_bcd_path = Some(bcd_path);
        }
    }

    Ok(result)
}

/// Detect `bootx64.efi` vs `bootaa64.efi` vs `bootia32.efi` from the PE machine field.
fn detect_efi_fallback_name(pe_path: &Path) -> &'static str {
    let Ok(data) = fs::read(pe_path) else {
        return "bootx64.efi";
    };
    if data.len() < 0x40 || &data[0..2] != b"MZ" {
        return "bootx64.efi";
    }
    let pe_off = u32::from_le_bytes(data[0x3c..0x40].try_into().unwrap()) as usize;
    if pe_off + 6 > data.len() || &data[pe_off..pe_off + 4] != b"PE\0\0" {
        return "bootx64.efi";
    }
    let machine = u16::from_le_bytes([data[pe_off + 4], data[pe_off + 5]]);
    match machine {
        0xaa64 => "bootaa64.efi",
        0x014c => "bootia32.efi",
        0x01c4 => "bootarm.efi",
        _ => "bootx64.efi",
    }
}

fn find_case_insensitive(dir: &Path, name: &str) -> Option<PathBuf> {
    let exact = dir.join(name);
    if exact.exists() {
        return Some(exact);
    }
    for entry in fs::read_dir(dir).ok()?.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
        {
            return Some(entry.path());
        }
    }
    None
}

fn copy_dir_recursive(src: &Path, dst: &Path, strip_ex_suffix: bool) -> Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let p = entry.path();
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        // When copying from `EFI_EX` / `Fonts_EX`, strip `_EX` before extension (e.g. `bootmgfw_EX.efi` -> `bootmgfw.efi`)
        let dst_name = if strip_ex_suffix {
            strip_ex_before_ext(&raw_name)
        } else {
            raw_name
        };
        let target = dst.join(dst_name);
        if p.is_dir() {
            fs::create_dir_all(&target)?;
            count += copy_dir_recursive(&p, &target, strip_ex_suffix)?;
        } else {
            fs::copy(&p, &target)?;
            count += 1;
        }
    }
    Ok(count)
}

fn strip_ex_before_ext(name: &str) -> String {
    if let Some(dot) = name.rfind('.') {
        let (stem, ext) = name.split_at(dot);
        if let Some(stripped) = stem.strip_suffix("_EX") {
            return format!("{stripped}{ext}");
        }
    }
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn bcdboot_deploys_efi_ex_and_generates_bcd() {
        let pid = std::process::id();
        let win = std::env::temp_dir().join(format!("lufus_bcdboot_win_{pid}"));
        let esp = std::env::temp_dir().join(format!("lufus_bcdboot_esp_{pid}"));
        let _ = fs::remove_dir_all(&win);
        let _ = fs::remove_dir_all(&esp);

        fs::create_dir_all(win.join("Boot/EFI_EX")).unwrap();
        fs::create_dir_all(win.join("Boot/Fonts_EX")).unwrap();
        fs::write(win.join("Boot/EFI_EX/bootmgfw_EX.efi"), b"FAKE_EFI").unwrap();
        fs::write(win.join("Boot/Fonts_EX/segoe_slboot_EX.ttf"), b"FONT").unwrap();
        fs::create_dir_all(&esp).unwrap();

        let opts = BcdBootOptions {
            windows_dir: win.clone(),
            system_mount: esp.clone(),
            firmware: FirmwareTarget::Uefi,
            bootex: true,
            os_locator: BcdPartitionLocator::Gpt {
                disk_guid: Uuid::new_v4(),
                partition_guid: Uuid::new_v4(),
            },
            boot_locator: BcdPartitionLocator::BootDevice,
            description: "Windows 11".into(),
            locale: "en-US".into(),
        };

        let res = run_bcdboot(&opts).unwrap();
        assert!(esp.join("EFI/Microsoft/Boot/bootmgfw.efi").is_file());
        assert!(esp.join("EFI/Boot/bootx64.efi").is_file());
        assert!(esp.join("EFI/Microsoft/Boot/Fonts/segoe_slboot.ttf").is_file());
        let bcd_path = res.uefi_bcd_path.unwrap();
        assert!(bcd_path.is_file());

        let store = BcdStore::open(&bcd_path).unwrap();
        assert!(store.resolve_identifier("{default}").is_ok());

        let _ = fs::remove_dir_all(&win);
        let _ = fs::remove_dir_all(&esp);
    }
}
