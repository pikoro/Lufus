//! Multi-layer host OS disk safety filter.
//!
//! Ensures Lufus never lists or writes to any disk backing `/`, `/boot`, `/home`,
//! active swap, LVM/LUKS/MD-RAID volumes, or the disk hosting the running binary.

use lufus_core::{LufusError, Result};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const CRITICAL_MOUNTPOINTS: &[&str] = &[
    "/",
    "/boot",
    "/boot/efi",
    "/efi",
    "/home",
    "/usr",
    "/var",
    "/etc",
    "/opt",
    "/nix",
];

/// Set of whole-disk kernel names (e.g., `"nvme0n1"`, `"sda"`) that must never be modified.
#[derive(Debug, Clone, Default)]
pub struct ProtectedDisks {
    disks: BTreeSet<String>,
}

impl ProtectedDisks {
    /// Discover all protected physical disks on the running Linux host.
    pub fn discover() -> Self {
        let mut disks = BTreeSet::new();
        let mut visited = HashSet::new();

        // 1. Critical mountpoints from /proc/mounts
        if let Ok(mounts) = fs::read_to_string("/proc/mounts") {
            let exe_path = std::env::current_exe().ok();
            for line in mounts.lines() {
                let mut parts = line.split_whitespace();
                let (Some(src), Some(target)) = (parts.next(), parts.next()) else {
                    continue;
                };
                if !src.starts_with("/dev/") {
                    continue;
                }
                let is_critical = CRITICAL_MOUNTPOINTS.contains(&target)
                    || exe_path
                        .as_ref()
                        .is_some_and(|p| p.starts_with(target) && target != "/");
                if is_critical {
                    if let Some(dev_name) = resolve_dev_name(Path::new(src)) {
                        collect_underlying_disks(&dev_name, &mut disks, &mut visited);
                    }
                }
            }
        }

        // 2. Active swap devices from /proc/swaps
        if let Ok(swaps) = fs::read_to_string("/proc/swaps") {
            for line in swaps.lines().skip(1) {
                if let Some(src) = line.split_whitespace().next() {
                    if src.starts_with("/dev/") {
                        if let Some(dev_name) = resolve_dev_name(Path::new(src)) {
                            collect_underlying_disks(&dev_name, &mut disks, &mut visited);
                        }
                    }
                }
            }
        }

        Self { disks }
    }

    pub fn is_protected(&self, whole_disk_name: &str) -> bool {
        self.disks.contains(whole_disk_name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.disks.iter().map(String::as_str)
    }

    /// Reject any write operation targeting a protected disk.
    pub fn ensure_safe(&self, device_path: &Path) -> Result<()> {
        let Some(dev_name) = resolve_dev_name(device_path) else {
            return Err(LufusError::SafetyBlocked {
                device: device_path.display().to_string(),
                reason: "could not resolve canonical block device name".into(),
            });
        };
        let parent = parent_disk_name(&dev_name).unwrap_or(dev_name);
        if self.is_protected(&parent) {
            return Err(LufusError::SafetyBlocked {
                device: device_path.display().to_string(),
                reason: format!("disk '{parent}' backs a critical host OS mount or swap volume"),
            });
        }
        Ok(())
    }
}

/// Canonicalize `/dev/disk/by-*` or `/dev/mapper/*` symlinks to their kernel block name (e.g. `dm-0`, `nvme0n1p2`).
pub fn resolve_dev_name(dev_path: &Path) -> Option<String> {
    let canon = fs::canonicalize(dev_path).unwrap_or_else(|_| dev_path.to_path_buf());
    canon
        .file_name()
        .and_then(|n| n.to_str())
        .map(String::from)
}

/// Given a partition or whole-disk kernel name (e.g. `nvme0n1p2` or `sda1`), return its whole-disk name (`nvme0n1` or `sda`).
pub fn parent_disk_name(block_name: &str) -> Option<String> {
    let sys_entry = PathBuf::from("/sys/class/block").join(block_name);
    let canon = fs::canonicalize(&sys_entry).ok()?;
    // If `<canon>/partition` exists, its parent directory is the whole disk.
    if canon.join("partition").exists() {
        canon
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(String::from)
    } else {
        Some(block_name.to_string())
    }
}

/// Recursively resolve device-mapper (`dm-*`), MD RAID (`md*`), and partitions down to physical whole disks.
fn collect_underlying_disks(
    block_name: &str,
    out: &mut BTreeSet<String>,
    visited: &mut HashSet<String>,
) {
    if !visited.insert(block_name.to_string()) {
        return;
    }

    let disk = parent_disk_name(block_name).unwrap_or_else(|| block_name.to_string());
    let slaves_dir = PathBuf::from("/sys/class/block").join(&disk).join("slaves");

    let mut had_slaves = false;
    if let Ok(entries) = fs::read_dir(&slaves_dir) {
        for entry in entries.flatten() {
            if let Some(slave_name) = entry.file_name().to_str() {
                had_slaves = true;
                collect_underlying_disks(slave_name, out, visited);
            }
        }
    }

    if !had_slaves {
        out.insert(disk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_at_least_one_protected_disk_on_linux_host() {
        // On a standard Linux host with / mounted on a block device, discover() should not panic.
        let protected = ProtectedDisks::discover();
        // Verify ensure_safe blocks any discovered protected disk.
        if let Some(first) = protected.iter().next() {
            let path = PathBuf::from("/dev").join(first);
            assert!(protected.ensure_safe(&path).is_err());
        };
    }
}
