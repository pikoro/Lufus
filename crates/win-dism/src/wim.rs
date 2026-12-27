//! Linux `wimlib-imagex` wrapper for WIM inspection, splitting (`4094 MiB` for FAT32),
//! `boot.wim` updates, and Windows To Go image application.

use lufus_core::{LufusError, Result};
use std::path::Path;
use std::process::Command;

/// Split a >4 GiB `install.wim` into `.swm` parts of at most `max_part_mb` MiB (Rufus uses 4094 MiB).
pub fn split_wim(src_wim: &Path, dst_swm: &Path, max_part_mb: u32) -> Result<()> {
    let mut cmd = Command::new("wimlib-imagex");
    cmd.arg("split")
        .arg(src_wim)
        .arg(dst_swm)
        .arg(max_part_mb.to_string());
    run_wimlib(cmd)
}

/// Apply a WIM/ESD image index to a target mounted directory or NTFS block device.
pub fn apply_wim_image(wim_path: &Path, index: u32, target: &Path) -> Result<()> {
    let mut cmd = Command::new("wimlib-imagex");
    cmd.arg("apply")
        .arg(wim_path)
        .arg(index.to_string())
        .arg(target);
    run_wimlib(cmd)
}

/// Query WIM metadata XML / edition listing via `wimlib-imagex info`.
pub fn get_wim_info(wim_path: &Path) -> Result<String> {
    let out = Command::new("wimlib-imagex")
        .arg("info")
        .arg(wim_path)
        .output()?;
    if !out.status.success() {
        return Err(LufusError::ExternalTool {
            tool: "wimlib-imagex".into(),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Extract a single file from a WIM image index into `dest_dir`.
pub fn extract_wim_file(
    wim_path: &Path,
    index: u32,
    internal_path: &str,
    dest_dir: &Path,
) -> Result<()> {
    let mut cmd = Command::new("wimlib-imagex");
    cmd.arg("extract")
        .arg(wim_path)
        .arg(index.to_string())
        .arg(internal_path)
        .arg("--dest-dir")
        .arg(dest_dir)
        .arg("--no-acls");
    run_wimlib(cmd)
}

/// Replace/add a file inside a WIM image index using `wimlib-imagex update --command="add ..."`.
pub fn update_wim_add_file(
    wim_path: &Path,
    index: u32,
    host_file: &Path,
    wim_dest_path: &str,
) -> Result<()> {
    let update_cmd = format!("add '{}' '{}'", host_file.display(), wim_dest_path);
    let mut cmd = Command::new("wimlib-imagex");
    cmd.arg("update")
        .arg(wim_path)
        .arg(index.to_string())
        .arg("--command")
        .arg(update_cmd);
    run_wimlib(cmd)
}

fn run_wimlib(mut cmd: Command) -> Result<()> {
    let out = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            LufusError::Unsupported(
                "wimlib-imagex not installed; install `wimtools` (Debian/Ubuntu) or `wimlib` (Arch/Fedora)".into(),
            )
        } else {
            LufusError::Io(e)
        }
    })?;
    if !out.status.success() {
        return Err(LufusError::ExternalTool {
            tool: "wimlib-imagex".into(),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(())
}
