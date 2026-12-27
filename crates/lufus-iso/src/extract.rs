//! ISO-9660/UDF extraction and ISO creation via Linux `xorriso` (replaces Windows `oscdimg.exe`).

use lufus_core::{LufusError, Result};
use std::path::Path;
use std::process::Command;

/// Extract all files from an ISO-9660/UDF image into `dest_dir` using `xorriso -osirrox on`.
pub fn extract_iso_to_dir(iso_path: &Path, dest_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dest_dir)?;
    let out = Command::new("xorriso")
        .args(["-osirrox", "on:auto_chmod_on", "-indev"])
        .arg(iso_path)
        .args(["-extract", "/"])
        .arg(dest_dir)
        .output()?;

    if !out.status.success() {
        return Err(LufusError::ExternalTool {
            tool: "xorriso".into(),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(())
}

/// Save a directory tree as an ISO-9660 + Joliet + Rock Ridge image using `xorriso -as mkisofs`
/// (Linux replacement for Windows `oscdimg.exe`).
pub fn create_iso_from_dir(source_dir: &Path, output_iso: &Path, volume_label: &str) -> Result<()> {
    let mut cmd = Command::new("xorriso");
    cmd.args(["-as", "mkisofs", "-R", "-J", "-joliet-long"]);
    if !volume_label.is_empty() {
        cmd.args(["-V", volume_label]);
    }
    cmd.arg("-o").arg(output_iso).arg(source_dir);

    let out = cmd.output()?;
    if !out.status.success() {
        return Err(LufusError::ExternalTool {
            tool: "xorriso".into(),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::scan_iso;

    #[test]
    fn roundtrip_create_and_scan_iso_with_xorriso() {
        // Only run if xorriso is installed
        if Command::new("xorriso").arg("-version").output().is_err() {
            return;
        }
        let pid = std::process::id();
        let src = std::env::temp_dir().join(format!("lufus_iso_src_{pid}"));
        let iso = std::env::temp_dir().join(format!("lufus_iso_out_{pid}.iso"));
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_file(&iso);

        std::fs::create_dir_all(src.join("EFI/BOOT")).unwrap();
        std::fs::create_dir_all(src.join("casper")).unwrap();
        std::fs::write(src.join("EFI/BOOT/bootx64.efi"), b"FAKE_EFI").unwrap();
        std::fs::write(src.join("md5sum.txt"), b"").unwrap();

        create_iso_from_dir(&src, &iso, "LUFUS_ISO").unwrap();
        let report = scan_iso(&iso).unwrap();
        assert_eq!(report.label, "LUFUS_ISO");
        assert!(report.has_efi);
        assert_eq!(report.efi_arches, vec!["x64"]);
        assert!(report.supports_persistence);
        assert!(report.has_md5sum);

        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_file(&iso);
    }
}
