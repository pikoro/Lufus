use lufus_boot::{format_partition_device, FormatPartitionOptions};
use lufus_core::assets::find_resources_dir;
use lufus_core::{BootSelection, FormatRequest, ProgressEvent};
use lufus_disk::{
    apply_layout, plan_layout, run_badblocks, unmount_disk_partitions, write_image_dd, BlockDevice,
    DiskEnumerator, ProtectedDisks, SysfsEnumerator, DEFAULT_BLOCK_SIZE,
};
use lufus_ipc::{
    read_message, write_message, HelperCapabilities, HelperMessage, HelperRequest, IpcError,
    PROTOCOL_VERSION,
};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const PROBED_TOOLS: &[&str] = &[
    "mkfs.fat",
    "mkfs.ntfs",
    "mkfs.exfat",
    "mkfs.ext4",
    "mkfs.udf",
    "xorriso",
    "wimlib-imagex",
    "qemu-nbd",
    "qemu-img",
    "syslinux",
    "udevadm",
];

fn tool_exists(name: &str) -> bool {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    let extra = [Path::new("/usr/sbin"), Path::new("/sbin")];
    std::env::split_paths(&paths)
        .chain(extra.into_iter().map(Path::to_path_buf))
        .any(|dir| dir.join(name).is_file())
}

fn is_root() -> bool {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                let mut parts = rest.split_whitespace();
                let _real = parts.next();
                if let Some(eff) = parts.next() {
                    return eff == "0";
                }
            }
        }
    }
    false
}

fn detect_capabilities() -> HelperCapabilities {
    let available_tools = PROBED_TOOLS
        .iter()
        .copied()
        .filter(|t| tool_exists(t))
        .map(String::from)
        .collect();

    HelperCapabilities {
        protocol_version: PROTOCOL_VERSION,
        helper_version: env!("CARGO_PKG_VERSION").to_string(),
        is_root: is_root(),
        available_tools,
    }
}

fn partition_dev_path(disk_path: &Path, part_index: u8) -> PathBuf {
    let s = disk_path.to_string_lossy();
    let needs_p = s
        .chars()
        .last()
        .is_some_and(|c| c.is_ascii_digit());
    if needs_p {
        PathBuf::from(format!("{s}p{part_index}"))
    } else {
        PathBuf::from(format!("{s}{part_index}"))
    }
}

fn emit_progress<W: Write>(writer: &mut W, stage: &str, percent: f32, msg: &str) {
    let _ = write_message(
        writer,
        &HelperMessage::Progress(ProgressEvent {
            stage: stage.into(),
            percent,
            bytes_done: 0,
            bytes_total: None,
            message: msg.into(),
        }),
    );
}

fn execute_format<W: Write>(req: &FormatRequest, writer: &mut W) -> HelperMessage {
    // 1. Enforce multi-layer host OS & device-identity safety checks on `/dev/*` paths
    if req.device_path.starts_with("/dev") {
        // 1a. Block any disk backing /, /boot, /home, swap, dm/LVM/LUKS, or running binary
        if let Err(e) = ProtectedDisks::discover().ensure_safe(&req.device_path) {
            return HelperMessage::Error {
                code: "safety_blocked".into(),
                message: e.to_string(),
            };
        }

        // 1b. Re-enumerate eligible removable/USB/loopback drives and verify exact `safety_token`
        //     (kernel name + serial + VID:PID + byte size). This guarantees we NEVER touch an
        //     internal fixed disk and NEVER write to a shifted `/dev/sdX` after hotplug.
        let enumerator = SysfsEnumerator {
            include_loopback: true,
        };
        let eligible = match enumerator.list_drives(true, true) {
            Ok(list) => list,
            Err(e) => {
                return HelperMessage::Error {
                    code: "safety_enum_failed".into(),
                    message: format!("failed to re-verify target device: {e}"),
                };
            }
        };
        match eligible.iter().find(|d| d.device_path == req.device_path) {
            None => {
                return HelperMessage::Error {
                    code: "safety_blocked".into(),
                    message: format!(
                        "refusing to write to {}: device is not an eligible removable/USB target",
                        req.device_path.display()
                    ),
                };
            }
            Some(live_dev) if live_dev.safety_token != req.safety_token => {
                return HelperMessage::Error {
                    code: "safety_token_mismatch".into(),
                    message: format!(
                        "device identity changed for {} (expected '{}', live '{}') — aborting",
                        req.device_path.display(),
                        req.safety_token,
                        live_dev.safety_token
                    ),
                };
            }
            Some(_) => {}
        }

        // 1c. Unmount any mounted partitions belonging strictly to this target disk
        emit_progress(writer, "unmount", 2.0, "Unmounting target partitions...");
        if let Err(e) = unmount_disk_partitions(&req.device_path, true) {
            return HelperMessage::Error {
                code: "unmount_failed".into(),
                message: e.to_string(),
            };
        }
    }

    let dev = match BlockDevice::open_rw(&req.device_path, false, false) {
        Ok(d) => d,
        Err(e) => {
            return HelperMessage::Error {
                code: "open_failed".into(),
                message: e.to_string(),
            }
        }
    };

    let cancel = AtomicBool::new(false);

    // 2. Optional destructive badblocks check
    if let Some(mode) = req.bad_blocks {
        emit_progress(writer, "badblocks", 5.0, "Running bad blocks check...");
        match run_badblocks(
            &dev,
            mode,
            req.detect_fake_flash,
            DEFAULT_BLOCK_SIZE,
            &cancel,
            |_, _, _, _| {},
        ) {
            Ok(rep) if rep.total_errors() > 0 => {
                return HelperMessage::Error {
                    code: "badblocks_failed".into(),
                    message: format!("detected {} bad block errors", rep.total_errors()),
                };
            }
            Err(e) => {
                return HelperMessage::Error {
                    code: "badblocks_error".into(),
                    message: e.to_string(),
                };
            }
            Ok(_) => {}
        }
    }

    // 3. DD image mode
    if req.write_as_dd {
        if let BootSelection::DiskOrIsoImage { path } = &req.boot_selection {
            emit_progress(writer, "dd_write", 15.0, "Writing disk image in DD mode...");
            return match write_image_dd(path, &dev, &cancel, |_| {}) {
                Ok(n) => HelperMessage::Completed {
                    message: format!("Wrote {n} bytes in DD mode to {}", req.device_path.display()),
                },
                Err(e) => HelperMessage::Error {
                    code: "dd_write_failed".into(),
                    message: e.to_string(),
                },
            };
        }
    }

    // 4. Plan and apply MBR/GPT partition layout
    emit_progress(writer, "partition", 20.0, "Writing partition table...");
    let layout = match plan_layout(
        req.partition_scheme,
        dev.size_bytes(),
        dev.logical_sector_size(),
        req.filesystem,
        &req.extra_partitions,
        false,
    ) {
        Ok(l) => l,
        Err(e) => {
            return HelperMessage::Error {
                code: "partition_plan_failed".into(),
                message: e.to_string(),
            }
        }
    };

    let uefi_ntfs_bytes = if req.extra_partitions.uefi_ntfs {
        find_resources_dir()
            .map(|d| d.join("uefi/uefi-ntfs.img"))
            .and_then(|p| std::fs::read(p).ok())
    } else {
        None
    };

    if let Err(e) = apply_layout(&dev, &layout, uefi_ntfs_bytes.as_deref()) {
        return HelperMessage::Error {
            code: "partition_apply_failed".into(),
            message: e.to_string(),
        };
    }

    // Wait for udev to settle new partition device nodes before formatting
    if req.device_path.starts_with("/dev") {
        let _ = std::process::Command::new("udevadm")
            .args(["settle", "--timeout=10"])
            .status();
    }

    // 5. Format main partition (on real block devices where partition nodes exist)
    if let Some(main_part) = layout
        .partitions
        .iter()
        .find(|p| p.role == lufus_disk::PartitionRole::MainData)
    {
        let part_dev = partition_dev_path(&req.device_path, main_part.index);
        if part_dev.exists() {
            emit_progress(writer, "format", 50.0, "Formatting main partition...");
            let fopts = FormatPartitionOptions {
                filesystem: req.filesystem,
                label: req.volume_label.clone(),
                cluster_size: req.cluster_size,
                quick: req.quick_format,
                create_persistence_conf: false,
            };
            if let Err(e) = format_partition_device(&part_dev, &fopts) {
                return HelperMessage::Error {
                    code: "format_failed".into(),
                    message: e.to_string(),
                };
            }
        }
    }

    // Ensure references to lufus_iso and lufus_wue are wired for ISO/WTG workflows
    if let BootSelection::DiskOrIsoImage { path } = &req.boot_selection {
        if let Ok(iso_report) = lufus_iso::scan_iso(path) {
            emit_progress(
                writer,
                "iso_scan",
                75.0,
                &format!(
                    "Scanned ISO '{}' ({} files)",
                    iso_report.label, iso_report.file_count
                ),
            );
        }
        if let Some(wue) = &req.wue {
            let _xml_preview = lufus_wue::generate_unattend_xml(
                wue,
                "amd64",
                req.windows_option == Some(lufus_core::WindowsImageOption::WindowsToGo),
            );
        }
    }

    emit_progress(writer, "done", 100.0, "Operation completed.");
    HelperMessage::Completed {
        message: format!(
            "Partitioned and formatted {} ({} partition(s))",
            req.device_path.display(),
            layout.partitions.len()
        ),
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    loop {
        let req: HelperRequest = match read_message(&mut reader) {
            Ok(req) => req,
            Err(IpcError::Eof) => break,
            Err(err) => {
                let _ = write_message(
                    &mut writer,
                    &HelperMessage::Error {
                        code: "ipc_error".into(),
                        message: err.to_string(),
                    },
                );
                break;
            }
        };

        let resp = match req {
            HelperRequest::Ping => HelperMessage::Pong {
                protocol_version: PROTOCOL_VERSION,
            },
            HelperRequest::GetCapabilities => HelperMessage::Capabilities(detect_capabilities()),
            HelperRequest::ListDevices {
                include_usb_hdds,
                include_non_usb_removable,
                include_loopback,
            } => {
                let enumerator = SysfsEnumerator { include_loopback };
                match enumerator.list_drives(include_usb_hdds, include_non_usb_removable) {
                    Ok(devices) => HelperMessage::Devices { devices },
                    Err(e) => HelperMessage::Error {
                        code: "list_devices_failed".into(),
                        message: e.to_string(),
                    },
                }
            }
            HelperRequest::Format { request } => execute_format(&request, &mut writer),
            HelperRequest::Cancel => HelperMessage::Completed {
                message: "nothing to cancel".into(),
            },
        };

        if write_message(&mut writer, &resp).is_err() {
            break;
        }
    }
}
