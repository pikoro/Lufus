use std::path::{Path, PathBuf};

/// Expected reusable binary asset paths copied from `rufus-4.16/res/`.
pub const REQUIRED_ASSETS: &[&str] = &[
    "uefi/uefi-ntfs.img",
    "grub/grldr.mbr",
    "grub2/boot.img",
    "grub2/core.img",
    "syslinux/ldlinux_v4.bss",
    "syslinux/ldlinux_v4.sys",
    "syslinux/ldlinux_v6.bss",
    "syslinux/ldlinux_v6.sys",
    "syslinux/mboot.c32",
    "mbr/msg.bin",
    "md5/bootx64.efi",
    "md5/bootaa64.efi",
    "md5/bootia32.efi",
    "dbx/dbx_x64.efiauth2",
    "dbx/dbx_aarch64.efiauth2",
    "setup/setup_x64.exe",
    "setup/setup_arm64.exe",
    "freedos/KERNEL.SYS",
    "freedos/COMMAND.COM",
];

/// Locate the `resources/` directory from `LUFUS_RESOURCES_DIR`, executable-relative,
/// `/usr/share/lufus/resources`, or the Cargo workspace root.
pub fn find_resources_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("LUFUS_RESOURCES_DIR") {
        let p = PathBuf::from(env_dir);
        if p.is_dir() {
            return Some(p);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1) {
            let candidate = ancestor.join("resources");
            if candidate.join("uefi/uefi-ntfs.img").is_file() {
                return Some(candidate);
            }
        }
    }

    let system_dir = PathBuf::from("/usr/share/lufus/resources");
    if system_dir.join("uefi/uefi-ntfs.img").is_file() {
        return Some(system_dir);
    }

    let manifest_rel = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources");
    if manifest_rel.join("uefi/uefi-ntfs.img").is_file() {
        return Some(manifest_rel);
    }

    None
}

/// Verify that all required binary payloads exist under `root`.
pub fn verify_assets(root: &Path) -> Vec<&'static str> {
    REQUIRED_ASSETS
        .iter()
        .copied()
        .filter(|rel| !root.join(rel).is_file())
        .collect()
}
