//! Bootloader configuration patcher ported from Rufus 4.16 `src/iso.c:fix_config()`.
//!
//! Rewrites ISO volume labels (`\x20`-escaped) to the target USB label, injects
//! `persistent` (Ubuntu/Mint) or `persistence` (Debian), removes `maybe-ubiquity`,
//! and patches RHEL 8.2+ `inst.stage2=` -> `inst.repo=`.

use lufus_core::Result;
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct FixConfigOptions {
    pub iso_label: String,
    pub usb_label: String,
    pub persistence_style: Option<String>, // "casper" -> persistent, "live" -> persistence
    pub is_rhel_netinst: bool,
}

/// Escape spaces as `\x20` for Linux kernel `LABEL=` / `CDLABEL=` arguments.
pub fn escape_label_spaces(label: &str) -> String {
    label.replace(' ', "\\x20")
}

/// Apply Rufus `fix_config` rules to an in-memory config file string.
/// Returns `(new_content, was_modified)`.
pub fn patch_config_text(content: &str, opts: &FixConfigOptions) -> (String, bool) {
    let mut updated = content.to_string();

    // 1. Rewrite ISO label -> USB label (both raw and \x20-escaped forms)
    if !opts.iso_label.is_empty()
        && !opts.usb_label.is_empty()
        && opts.iso_label != opts.usb_label
    {
        let escaped_iso = escape_label_spaces(&opts.iso_label);
        let escaped_usb = escape_label_spaces(&opts.usb_label);
        updated = updated.replace(&escaped_iso, &escaped_usb);
        updated = updated.replace(&opts.iso_label, &escaped_usb);
    }

    // 2. Patch RHEL 8.2+ `inst.stage2=` -> `inst.repo=` (except netinst ISOs)
    if !opts.is_rhel_netinst && updated.contains("inst.stage2=") {
        updated = updated.replace("inst.stage2=", "inst.repo=");
    }

    // 3. Inject persistence kernel argument if requested
    if let Some(style) = opts.persistence_style.as_deref() {
        let arg = if style == "casper" {
            "persistent"
        } else {
            "persistence"
        };

        // Remove `maybe-ubiquity` when enabling Ubuntu persistence
        if style == "casper" {
            updated = updated.replace("maybe-ubiquity ", "");
            updated = updated.replace(" maybe-ubiquity", "");
        }

        // Inject `persistent` / `persistence` after `boot=casper` or `boot=live` if not already present
        let re = Regex::new(r"(?m)(boot=(?:casper|live))(\s|$)").unwrap();
        if !updated.contains(arg) {
            updated = re
                .replace_all(&updated, format!("$1 {arg}$2"))
                .into_owned();
        }
    }

    let modified = updated != content;
    (updated, modified)
}

/// Walk standard bootloader config paths under `usb_root`, patch them in place,
/// and return the relative paths of all modified files (for `md5sum.txt` recalculation).
pub fn fix_configs_in_tree(usb_root: &Path, opts: &FixConfigOptions) -> Result<Vec<PathBuf>> {
    const CANDIDATES: &[&str] = &[
        "boot/grub/grub.cfg",
        "boot/grub/loopback.cfg",
        "EFI/BOOT/grub.cfg",
        "isolinux/isolinux.cfg",
        "isolinux/txt.cfg",
        "isolinux/live.cfg",
        "syslinux/syslinux.cfg",
        "syslinux.cfg",
    ];

    let mut modified_rel_paths = Vec::new();

    for rel in CANDIDATES {
        let full = usb_root.join(rel);
        if full.is_file() {
            if let Ok(raw) = fs::read_to_string(&full) {
                let (patched, changed) = patch_config_text(&raw, opts);
                if changed {
                    fs::write(&full, patched)?;
                    modified_rel_paths.push(PathBuf::from(rel));
                }
            }
        }
    }

    // Also patch systemd-boot `/loader/entries/*.conf` (e.g. Arch Linux)
    let entries_dir = usb_root.join("loader/entries");
    if entries_dir.is_dir() {
        if let Ok(read_dir) = fs::read_dir(&entries_dir) {
            for entry in read_dir.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("conf") && p.is_file() {
                    if let Ok(raw) = fs::read_to_string(&p) {
                        let (patched, changed) = patch_config_text(&raw, opts);
                        if changed {
                            fs::write(&p, patched)?;
                            if let Ok(rel) = p.strip_prefix(usb_root) {
                                modified_rel_paths.push(rel.to_path_buf());
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(modified_rel_paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_grub_cfg_for_ubuntu_persistence_and_label() {
        let cfg = "linux /casper/vmlinuz boot=casper maybe-ubiquity root=LABEL=Ubuntu\\x2024.04 quiet ---\n";
        let opts = FixConfigOptions {
            iso_label: "Ubuntu 24.04".into(),
            usb_label: "LUFUS USB".into(),
            persistence_style: Some("casper".into()),
            is_rhel_netinst: false,
        };
        let (out, changed) = patch_config_text(cfg, &opts);
        assert!(changed);
        assert!(out.contains("boot=casper persistent"));
        assert!(!out.contains("maybe-ubiquity"));
        assert!(out.contains("LABEL=LUFUS\\x20USB"));
    }

    #[test]
    fn patches_rhel_stage2_to_repo() {
        let cfg = "linuxefi /images/pxeboot/vmlinuz inst.stage2=hd:LABEL=RHEL-9 quiet\n";
        let opts = FixConfigOptions {
            iso_label: "RHEL-9".into(),
            usb_label: "RHEL-9".into(),
            persistence_style: None,
            is_rhel_netinst: false,
        };
        let (out, changed) = patch_config_text(cfg, &opts);
        assert!(changed);
        assert!(out.contains("inst.repo=hd:LABEL=RHEL-9"));
    }
}
