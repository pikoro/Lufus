//! Linux `mkfs.*` filesystem formatter dispatcher (FAT16/32, NTFS, exFAT, UDF, ext2/3/4).
//!
//! Uses pure-Rust `format_large_fat32` for `LargeFat32` and standard Linux `mkfs.*` tools
//! for NTFS, exFAT, UDF, and ext2/3/4 (including Debian Live `persistence.conf` population
//! via `mke2fs -d`).

use crate::fat32::{format_large_fat32, Fat32FormatOptions};
use lufus_core::{FileSystem, LufusError, Result};
use lufus_disk::BlockDevice;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct FormatPartitionOptions {
    pub filesystem: FileSystem,
    pub label: String,
    pub cluster_size: Option<u32>,
    pub quick: bool,
    /// When `true` on ext2/3/4, creates `/persistence.conf` containing `/ union\n`.
    pub create_persistence_conf: bool,
}

/// Format a Linux partition block device (e.g. `/dev/sdb1` or `/dev/loop0p1`).
pub fn format_partition_device(
    partition_dev: &Path,
    opts: &FormatPartitionOptions,
) -> Result<()> {
    match opts.filesystem {
        FileSystem::LargeFat32 => {
            let dev = BlockDevice::open_rw(partition_dev, false, false)?;
            let spc = opts
                .cluster_size
                .map(|c| (c / dev.logical_sector_size()).max(1));
            let fopts = Fat32FormatOptions {
                partition_offset_bytes: 0,
                partition_size_bytes: dev.size_bytes(),
                sector_size: dev.logical_sector_size(),
                sectors_per_cluster: spc,
                volume_label: opts.label.clone(),
                hidden_sectors: 0,
            };
            format_large_fat32(&dev, &fopts)?;
            Ok(())
        }
        FileSystem::Fat16 => {
            let mut cmd = Command::new("mkfs.fat");
            cmd.args(["-F", "16"]);
            if !opts.label.is_empty() {
                cmd.args(["-n", &truncate_fat_label(&opts.label)]);
            }
            if let Some(cs) = opts.cluster_size {
                let spc = (cs / 512).max(1);
                cmd.args(["-s", &spc.to_string()]);
            }
            cmd.arg(partition_dev);
            run_mkfs("mkfs.fat", cmd)
        }
        FileSystem::Fat32 => {
            let mut cmd = Command::new("mkfs.fat");
            cmd.args(["-F", "32"]);
            if !opts.label.is_empty() {
                cmd.args(["-n", &truncate_fat_label(&opts.label)]);
            }
            if let Some(cs) = opts.cluster_size {
                let spc = (cs / 512).max(1);
                cmd.args(["-s", &spc.to_string()]);
            }
            cmd.arg(partition_dev);
            run_mkfs("mkfs.fat", cmd)
        }
        FileSystem::Ntfs => {
            let mut cmd = Command::new("mkfs.ntfs");
            cmd.arg("-F");
            if opts.quick {
                cmd.arg("-Q");
            }
            if !opts.label.is_empty() {
                cmd.args(["-L", &opts.label]);
            }
            if let Some(cs) = opts.cluster_size {
                cmd.args(["-c", &cs.to_string()]);
            }
            cmd.arg(partition_dev);
            run_mkfs("mkfs.ntfs", cmd)
        }
        FileSystem::ExFat => {
            let mut cmd = Command::new("mkfs.exfat");
            if !opts.label.is_empty() {
                cmd.args(["-L", &opts.label]);
            }
            if let Some(cs) = opts.cluster_size {
                cmd.args(["-c", &cs.to_string()]);
            }
            cmd.arg(partition_dev);
            run_mkfs("mkfs.exfat", cmd)
        }
        FileSystem::Udf => {
            let mut cmd = Command::new("mkfs.udf");
            if !opts.label.is_empty() {
                cmd.args(["-l", &opts.label]);
            }
            cmd.arg(partition_dev);
            run_mkfs("mkfs.udf", cmd)
        }
        FileSystem::Ext2 | FileSystem::Ext3 | FileSystem::Ext4 => {
            let fs_type = match opts.filesystem {
                FileSystem::Ext2 => "ext2",
                FileSystem::Ext3 => "ext3",
                FileSystem::Ext4 => "ext4",
                _ => unreachable!(),
            };
            let mut cmd = Command::new("mke2fs");
            cmd.args(["-t", fs_type, "-F"]);
            if !opts.label.is_empty() {
                cmd.args(["-L", &opts.label]);
            }

            // Populate Debian Live `persistence.conf` directly via `mke2fs -d` (no mount needed!)
            let temp_dir = if opts.create_persistence_conf {
                let d = std::env::temp_dir().join(format!(
                    "lufus_persist_{}",
                    std::process::id()
                ));
                std::fs::create_dir_all(&d)?;
                std::fs::write(d.join("persistence.conf"), "/ union\n")?;
                cmd.arg("-d").arg(&d);
                Some(d)
            } else {
                None
            };

            cmd.arg(partition_dev);
            let res = run_mkfs("mke2fs", cmd);
            if let Some(d) = temp_dir {
                let _ = std::fs::remove_dir_all(d);
            }
            res
        }
    }
}

fn truncate_fat_label(label: &str) -> String {
    label
        .chars()
        .filter(|c| c.is_ascii())
        .map(|c| c.to_ascii_uppercase())
        .take(11)
        .collect()
}

fn run_mkfs(tool: &str, mut cmd: Command) -> Result<()> {
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(LufusError::ExternalTool {
            tool: tool.into(),
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(())
}
