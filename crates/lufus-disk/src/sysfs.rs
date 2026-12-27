//! Pure-Rust `/sys/block` + `/proc/mounts` disk enumerator with USB topology & speed detection.

use crate::hdd_vs_ufd::score_hdd;
use crate::safety::{parent_disk_name, resolve_dev_name, ProtectedDisks};
use crate::DiskEnumerator;
use lufus_core::{DriveInfo, Result, UsbSpeed};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Linux `sysfs` block device enumerator.
#[derive(Debug, Default, Clone)]
pub struct SysfsEnumerator {
    /// When `true`, also include `/dev/loop*` devices (useful for loopback integration tests).
    pub include_loopback: bool,
}

impl SysfsEnumerator {
    pub fn new() -> Self {
        Self::default()
    }
}

impl DiskEnumerator for SysfsEnumerator {
    fn list_drives(
        &self,
        include_usb_hdds: bool,
        include_non_usb_removable: bool,
    ) -> Result<Vec<DriveInfo>> {
        let protected = ProtectedDisks::discover();
        let mounts_by_disk = collect_mounts_by_disk();
        let mut drives = Vec::new();

        let entries = match fs::read_dir("/sys/block") {
            Ok(e) => e,
            Err(_) => return Ok(drives),
        };

        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(String::from) else {
                continue;
            };

            if is_virtual_or_ignored_name(&name, self.include_loopback) {
                continue;
            }
            if protected.is_protected(&name) {
                continue;
            }

            let sys_block = entry.path();
            let size_sectors = read_u64(&sys_block.join("size")).unwrap_or(0);
            if size_sectors == 0 {
                continue;
            }
            let size_bytes = size_sectors.saturating_mul(512);
            let logical_sector_size =
                read_u32(&sys_block.join("queue/logical_block_size")).unwrap_or(512);
            let physical_sector_size =
                read_u32(&sys_block.join("queue/physical_block_size")).unwrap_or(logical_sector_size);
            let is_removable = read_u32(&sys_block.join("removable")).unwrap_or(0) != 0;

            let usb = inspect_usb_ancestry(&sys_block);
            let is_usb = usb.is_some();
            let is_mmc = name.starts_with("mmcblk");
            let is_loop = name.starts_with("loop");

            let vendor = read_trimmed(&sys_block.join("device/vendor"))
                .or_else(|| usb.as_ref().and_then(|u| u.manufacturer.clone()))
                .unwrap_or_default();
            let model = read_trimmed(&sys_block.join("device/model"))
                .or_else(|| usb.as_ref().and_then(|u| u.product.clone()))
                .unwrap_or_else(|| name.clone());
            let serial = read_trimmed(&sys_block.join("device/serial"))
                .or_else(|| usb.as_ref().and_then(|u| u.serial.clone()));

            let vid = usb.as_ref().and_then(|u| u.vid);
            let pid = usb.as_ref().and_then(|u| u.pid);
            let is_uasp = usb.as_ref().is_some_and(|u| u.is_uasp);
            let usb_speed = usb.as_ref().map_or(UsbSpeed::Unknown, |u| u.speed);

            let (hdd_score, _) = score_hdd(!is_removable, size_bytes, vid, pid, &model);
            let is_hdd_heuristic = hdd_score > 0;

            // Filtering rules mirroring Rufus `dev.c`:
            if !is_loop {
                if is_usb {
                    if is_hdd_heuristic && !include_usb_hdds {
                        continue;
                    }
                } else if is_mmc {
                    // SD/MMC card readers are allowed as removable media
                } else if is_removable {
                    if !include_non_usb_removable {
                        continue;
                    }
                } else {
                    // Non-USB fixed internal disks are never listed
                    continue;
                }
            }

            let device_path = PathBuf::from("/dev").join(&name);
            let safety_token = build_safety_token(&name, serial.as_deref(), vid, pid, size_bytes);
            let mounted_partitions = mounts_by_disk.get(&name).cloned().unwrap_or_default();

            drives.push(DriveInfo {
                device_path,
                safety_token,
                model,
                vendor,
                serial,
                size_bytes,
                logical_sector_size,
                physical_sector_size,
                is_removable,
                is_usb,
                is_uasp,
                is_hdd_heuristic,
                usb_speed,
                vid,
                pid,
                mounted_partitions,
            });
        }

        // Rufus sorts drives by size ascending.
        drives.sort_by_key(|d| d.size_bytes);
        Ok(drives)
    }
}

/// Deterministic token used by `lufus-helper` to verify the device didn't change between
/// UI selection and privileged format execution.
pub fn build_safety_token(
    name: &str,
    serial: Option<&str>,
    vid: Option<u16>,
    pid: Option<u16>,
    size_bytes: u64,
) -> String {
    format!(
        "{}:{}:{:04x}:{:04x}:{}",
        name,
        serial.unwrap_or("-"),
        vid.unwrap_or(0),
        pid.unwrap_or(0),
        size_bytes
    )
}

#[derive(Debug)]
struct UsbMetadata {
    vid: Option<u16>,
    pid: Option<u16>,
    speed: UsbSpeed,
    is_uasp: bool,
    manufacturer: Option<String>,
    product: Option<String>,
    serial: Option<String>,
}

fn inspect_usb_ancestry(sys_block: &Path) -> Option<UsbMetadata> {
    let dev_link = fs::canonicalize(sys_block.join("device")).ok()?;
    let mut is_uasp = false;

    for ancestor in dev_link.ancestors() {
        // Check USB interface driver (`uas` vs `usb-storage`)
        if let Ok(driver) = fs::canonicalize(ancestor.join("driver")) {
            if driver.file_name().and_then(|n| n.to_str()) == Some("uas") {
                is_uasp = true;
            }
        }

        let vid_path = ancestor.join("idVendor");
        let pid_path = ancestor.join("idProduct");
        if vid_path.is_file() && pid_path.is_file() {
            let vid = read_hex_u16(&vid_path);
            let pid = read_hex_u16(&pid_path);
            let speed = read_trimmed(&ancestor.join("speed"))
                .map(|s| parse_usb_speed(&s))
                .unwrap_or(UsbSpeed::Unknown);
            return Some(UsbMetadata {
                vid,
                pid,
                speed,
                is_uasp,
                manufacturer: read_trimmed(&ancestor.join("manufacturer")),
                product: read_trimmed(&ancestor.join("product")),
                serial: read_trimmed(&ancestor.join("serial")),
            });
        }
    }
    None
}

fn parse_usb_speed(speed_mbps: &str) -> UsbSpeed {
    match speed_mbps.trim() {
        "1.5" => UsbSpeed::Low,
        "12" => UsbSpeed::Full,
        "480" => UsbSpeed::High,
        "5000" => UsbSpeed::Super,
        "10000" => UsbSpeed::SuperPlus,
        "20000" => UsbSpeed::SuperPlus2,
        "40000" => UsbSpeed::Usb4Gen3,
        "80000" => UsbSpeed::Usb4Gen4,
        _ => UsbSpeed::Unknown,
    }
}

fn is_virtual_or_ignored_name(name: &str, include_loopback: bool) -> bool {
    if name.starts_with("loop") {
        return !include_loopback;
    }
    name.starts_with("ram")
        || name.starts_with("zram")
        || name.starts_with("dm-")
        || name.starts_with("md")
        || name.starts_with("sr")
        || name.starts_with("fd")
        || name.starts_with("nbd")
}

fn collect_mounts_by_disk() -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let Ok(mounts) = fs::read_to_string("/proc/mounts") else {
        return map;
    };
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
            map.entry(parent).or_default().push(target.to_string());
        }
    }
    map
}

fn read_trimmed(path: &Path) -> Option<String> {
    let s = fs::read_to_string(path).ok()?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn read_u64(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

fn read_u32(path: &Path) -> Option<u32> {
    read_trimmed(path)?.parse().ok()
}

fn read_hex_u16(path: &Path) -> Option<u16> {
    u16::from_str_radix(read_trimmed(path)?.trim_start_matches("0x"), 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usb_speeds() {
        assert_eq!(parse_usb_speed("480"), UsbSpeed::High);
        assert_eq!(parse_usb_speed("5000"), UsbSpeed::Super);
        assert_eq!(parse_usb_speed("10000"), UsbSpeed::SuperPlus);
        assert_eq!(parse_usb_speed("20000"), UsbSpeed::SuperPlus2);
    }
}
