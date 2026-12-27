//! `md5sum.txt` / `MD5SUMS` updater and `uefi-md5sum` pre-boot validator installer
//! (ported from Rufus 4.16 `src/hash.c:UpdateMD5Sum()`).

use lufus_core::Result;
use md5::{Digest, Md5};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Compute lowercase hexadecimal MD5 digest of a file.
pub fn compute_file_md5(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Md5::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok((hex, total))
}

/// Update `md5sum.txt` (or `MD5SUMS`) in `usb_root` for any `modified_files` that Rufus/Lufus
/// patched during extraction, and optionally install `resources/md5/boot<arch>.efi` (`uefi-md5sum`).
pub fn update_md5sum_and_install_validator(
    usb_root: &Path,
    modified_files: &[PathBuf],
    install_uefi_md5sum: bool,
    resources_dir: Option<&Path>,
) -> Result<bool> {
    let md5_path = if usb_root.join("md5sum.txt").is_file() {
        usb_root.join("md5sum.txt")
    } else if usb_root.join("MD5SUMS").is_file() {
        usb_root.join("MD5SUMS")
    } else {
        return Ok(false);
    };

    let modified_set: HashSet<String> = modified_files
        .iter()
        .map(|p| {
            p.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches("./")
                .trim_start_matches('/')
                .to_ascii_lowercase()
        })
        .collect();

    let raw = fs::read_to_string(&md5_path)?;
    let mut total_bytes: u64 = 0;
    let mut out_lines = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            out_lines.push(line.to_string());
            continue;
        }

        // Standard format: `<32-hex-md5>  ./path/to/file`
        if trimmed.len() > 34 && trimmed.as_bytes()[32] == b' ' {
            let rel_raw = trimmed[32..].trim_start();
            let norm = rel_raw
                .trim_start_matches("./")
                .trim_start_matches('/')
                .to_ascii_lowercase();
            let full_path = usb_root.join(rel_raw.trim_start_matches("./"));

            if let Ok(meta) = fs::metadata(&full_path) {
                total_bytes = total_bytes.saturating_add(meta.len());
            }

            if modified_set.contains(&norm) && full_path.is_file() {
                let (new_md5, _) = compute_file_md5(&full_path)?;
                out_lines.push(format!("{new_md5}  {rel_raw}"));
                continue;
            }
        }
        out_lines.push(line.to_string());
    }

    let mut final_content = String::new();
    if install_uefi_md5sum {
        final_content.push_str(&format!("# md5sum_totalbytes = {total_bytes}\n"));
    }
    for l in out_lines {
        final_content.push_str(&l);
        final_content.push('\n');
    }
    fs::write(&md5_path, final_content)?;

    if install_uefi_md5sum {
        if let Some(res_dir) = resources_dir {
            install_uefi_md5sum_bootloaders(usb_root, res_dir)?;
        }
    }

    Ok(true)
}

fn install_uefi_md5sum_bootloaders(usb_root: &Path, resources_dir: &Path) -> Result<()> {
    let efi_boot_dir = usb_root.join("EFI/BOOT");
    if !efi_boot_dir.is_dir() {
        return Ok(());
    }
    for arch in ["x64", "aa64", "ia32", "arm", "riscv64", "loongarch64"] {
        let target = efi_boot_dir.join(format!("boot{arch}.efi"));
        let backup = efi_boot_dir.join(format!("boot{arch}_original.efi"));
        let validator = resources_dir.join(format!("md5/boot{arch}.efi"));
        if target.is_file() && validator.is_file() && !backup.exists() {
            fs::rename(&target, &backup)?;
            fs::copy(&validator, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recomputes_md5_for_modified_config() {
        let tmp = std::env::temp_dir().join(format!(
            "lufus_md5_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("boot/grub")).unwrap();
        fs::write(tmp.join("boot/grub/grub.cfg"), "patched content\n").unwrap();
        fs::write(
            tmp.join("md5sum.txt"),
            "00000000000000000000000000000000  ./boot/grub/grub.cfg\n",
        )
        .unwrap();

        let (expected_md5, _) = compute_file_md5(&tmp.join("boot/grub/grub.cfg")).unwrap();
        let updated = update_md5sum_and_install_validator(
            &tmp,
            &[PathBuf::from("boot/grub/grub.cfg")],
            true,
            None,
        )
        .unwrap();
        assert!(updated);

        let result = fs::read_to_string(tmp.join("md5sum.txt")).unwrap();
        assert!(result.starts_with("# md5sum_totalbytes = 16\n"));
        assert!(result.contains(&format!("{expected_md5}  ./boot/grub/grub.cfg")));

        let _ = fs::remove_dir_all(&tmp);
    }
}
