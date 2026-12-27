//! `/proc`-based locking process detection (replaces Rufus `process.c`'s `NtQuerySystemInformation`)
//! and safe partition unmounting via `libc::umount2`.

use crate::safety::{parent_disk_name, resolve_dev_name};
use lufus_core::{LufusError, Result};
use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// A process currently holding open file descriptors or a working directory on a target drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockingProcess {
    pub pid: u32,
    pub name: String,
    pub cmdline: String,
    pub matched_paths: Vec<String>,
}

/// Scan `/proc/<pid>/{fd,cwd}` to find processes holding references to `device_path`,
/// any of its partitions, or any of its `mounted_paths`.
pub fn find_locking_processes(
    device_path: &Path,
    mounted_paths: &[String],
) -> Vec<LockingProcess> {
    let my_pid = std::process::id();
    let target_disk = resolve_dev_name(device_path)
        .and_then(|n| parent_disk_name(&n).or(Some(n)))
        .unwrap_or_default();

    let mut results = Vec::new();
    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return results;
    };

    for entry in proc_entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == my_pid {
            continue;
        }

        let proc_dir = entry.path();
        let mut matched = Vec::new();

        // Check /proc/<pid>/cwd
        if let Ok(cwd) = fs::read_link(proc_dir.join("cwd")) {
            if path_matches_target(&cwd, &target_disk, mounted_paths) {
                matched.push(cwd.display().to_string());
            }
        }

        // Check /proc/<pid>/fd/*
        if let Ok(fds) = fs::read_dir(proc_dir.join("fd")) {
            for fd in fds.flatten() {
                if let Ok(target) = fs::read_link(fd.path()) {
                    if path_matches_target(&target, &target_disk, mounted_paths) {
                        let s = target.display().to_string();
                        if !matched.contains(&s) {
                            matched.push(s);
                        }
                    }
                }
            }
        }

        if !matched.is_empty() {
            let name = fs::read_to_string(proc_dir.join("comm"))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| format!("pid-{pid}"));
            let cmdline = fs::read(proc_dir.join("cmdline"))
                .map(|bytes| {
                    bytes
                        .split(|&b| b == 0)
                        .filter(|s| !s.is_empty())
                        .map(|s| String::from_utf8_lossy(s).into_owned())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();

            results.push(LockingProcess {
                pid,
                name,
                cmdline,
                matched_paths: matched,
            });
        }
    }

    results.sort_by_key(|p| p.pid);
    results
}

fn path_matches_target(path: &Path, target_disk: &str, mounted_paths: &[String]) -> bool {
    if let Some(s) = path.to_str() {
        // Match direct block device or partition under /dev/
        if !target_disk.is_empty() && s.starts_with("/dev/") {
            if let Some(dev_name) = resolve_dev_name(path) {
                let parent = parent_disk_name(&dev_name).unwrap_or(dev_name);
                if parent == target_disk {
                    return true;
                }
            }
        }

        // Match any file inside a mounted partition of this disk
        for mnt in mounted_paths {
            if mnt == "/" {
                continue;
            }
            if s == mnt || s.starts_with(&format!("{mnt}/")) {
                return true;
            }
        }
    }
    false
}

/// Unmount all mounted partitions belonging to `device_path`.
/// Returns the list of mountpoints that were unmounted.
pub fn unmount_disk_partitions(device_path: &Path, detach_fallback: bool) -> Result<Vec<String>> {
    let target_disk = resolve_dev_name(device_path)
        .and_then(|n| parent_disk_name(&n).or(Some(n)))
        .ok_or_else(|| {
            LufusError::InvalidArgument(format!("invalid device path: {}", device_path.display()))
        })?;

    let mounts = fs::read_to_string("/proc/mounts")?;
    let mut targets = Vec::new();
    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let (Some(src), Some(target)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !src.starts_with("/dev/") {
            continue;
        }
        if let Some(dev_name) = resolve_dev_name(Path::new(src)) {
            let parent = parent_disk_name(&dev_name).unwrap_or(dev_name);
            if parent == target_disk {
                targets.push(unescape_proc_mount(target));
            }
        }
    }

    // Unmount deepest mountpoints first
    targets.sort_by(|a, b| b.len().cmp(&a.len()));
    let mut unmounted = Vec::new();
    for mnt in targets {
        let c_path = CString::new(Path::new(&mnt).as_os_str().as_bytes())
            .map_err(|_| LufusError::InvalidArgument(format!("invalid mount path: {mnt}")))?;
        let rc = unsafe { libc::umount2(c_path.as_ptr(), 0) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if detach_fallback && err.raw_os_error() == Some(libc::EBUSY) {
                let rc2 = unsafe { libc::umount2(c_path.as_ptr(), libc::MNT_DETACH) };
                if rc2 != 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
            } else {
                return Err(err.into());
            }
        }
        unmounted.push(mnt);
    }

    Ok(unmounted)
}

/// Decode octal escapes (such as `\040` for space) in `/proc/mounts` paths.
fn unescape_proc_mount(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            if let Ok(oct) = std::str::from_utf8(&bytes[i + 1..i + 4]) {
                if let Ok(val) = u8::from_str_radix(oct, 8) {
                    out.push(val);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_proc_mount_spaces() {
        assert_eq!(
            unescape_proc_mount("/media/user/My\\040USB\\040Drive"),
            "/media/user/My USB Drive"
        );
    }
}
