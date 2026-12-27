mod deploy;

use deploy::{apply_linux_preconfig, copy_tree_with_progress, sync_with_progress, MountGuard};
use lufus_boot::{format_partition_device, sanitize_volume_label, FormatPartitionOptions};
use lufus_core::assets::find_resources_dir;
use lufus_core::{BootSelection, FileSystem, FormatRequest, ProgressEvent, WindowsImageOption};
use lufus_disk::{
    apply_layout, plan_layout, run_badblocks, unmount_disk_partitions, write_image_dd, BlockDevice,
    DiskEnumerator, PartitionRole, ProtectedDisks, SysfsEnumerator, DEFAULT_BLOCK_SIZE,
};
use lufus_ipc::{
    read_message, write_message, HelperCapabilities, HelperMessage, HelperRequest, IpcError,
    PROTOCOL_VERSION,
};
use lufus_iso::{fix_configs_in_tree, update_md5sum_and_install_validator, FixConfigOptions};
use lufus_wue::{
    apply_standard_install_customizations, generate_unattend_xml, setup_windows_to_go,
    WindowsToGoOptions,
};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use win_bcd::{BcdPartitionLocator, FirmwareTarget};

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
    emit_progress(writer, "partition", 3.0, "Writing partition table...");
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

    // 5. Format partitions (on real block devices where partition nodes exist)
    let mut main_part_dev: Option<PathBuf> = None;
    let mut esp_part_dev: Option<PathBuf> = None;

    for part in &layout.partitions {
        let part_dev = partition_dev_path(&req.device_path, part.index);
        if !part_dev.exists() {
            continue;
        }
        match part.role {
            PartitionRole::Esp => {
                emit_progress(writer, "format_esp", 5.0, "Formatting EFI System Partition...");
                let fopts = FormatPartitionOptions {
                    filesystem: FileSystem::Fat32,
                    label: "ESP".into(),
                    cluster_size: None,
                    quick: true,
                    create_persistence_conf: false,
                };
                if let Err(e) = format_partition_device(&part_dev, &fopts) {
                    return HelperMessage::Error {
                        code: "format_esp_failed".into(),
                        message: e.to_string(),
                    };
                }
                esp_part_dev = Some(part_dev);
            }
            PartitionRole::MainData => {
                emit_progress(writer, "format", 7.0, "Formatting main partition...");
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
                main_part_dev = Some(part_dev);
            }
            PartitionRole::Persistence => {
                emit_progress(writer, "format_persist", 9.0, "Formatting persistence partition...");
                let fopts = FormatPartitionOptions {
                    filesystem: FileSystem::Ext4,
                    label: "persistence".into(),
                    cluster_size: None,
                    quick: true,
                    create_persistence_conf: true,
                };
                if let Err(e) = format_partition_device(&part_dev, &fopts) {
                    return HelperMessage::Error {
                        code: "format_persistence_failed".into(),
                        message: e.to_string(),
                    };
                }
            }
            PartitionRole::UefiNtfs | PartitionRole::Msr | PartitionRole::BiosCompat => {}
        }
    }

    // 6. Deploy ISO contents, bootloader patches, Linux pre-config, or Windows WUE/WTG
    let mut deploy_summary = String::new();
    if let BootSelection::DiskOrIsoImage { path } = &req.boot_selection {
        let iso_report = lufus_iso::scan_iso(path).ok();
        if let Some(ref rep) = iso_report {
            emit_progress(
                writer,
                "iso_scan",
                10.0,
                &format!("Scanned ISO '{}' ({} files)", rep.label, rep.file_count),
            );
        }

        if let Some(ref part_dev) = main_part_dev {
            emit_progress(writer, "mount", 11.0, "Mounting target partition...");
            let usb_mnt = match MountGuard::mount(part_dev, &[], "usb") {
                Ok(m) => m,
                Err(e) => {
                    return HelperMessage::Error {
                        code: "mount_usb_failed".into(),
                        message: format!("failed to mount {}: {e}", part_dev.display()),
                    };
                }
            };

            let resources_dir = find_resources_dir();

            if req.windows_option == Some(WindowsImageOption::WindowsToGo) {
                emit_progress(writer, "wtg_mount", 58.0, "Mounting Windows ISO for Windows To Go...");
                let iso_mnt = match MountGuard::mount(path, &["loop", "ro"], "iso") {
                    Ok(m) => m,
                    Err(e) => {
                        return HelperMessage::Error {
                            code: "mount_iso_failed".into(),
                            message: format!("failed to loop-mount ISO {}: {e}", path.display()),
                        };
                    }
                };
                let wim_path = {
                    let wim = iso_mnt.path().join("sources/install.wim");
                    let esd = iso_mnt.path().join("sources/install.esd");
                    if wim.is_file() {
                        wim
                    } else if esd.is_file() {
                        esd
                    } else {
                        return HelperMessage::Error {
                            code: "wtg_no_wim".into(),
                            message: "ISO does not contain sources/install.wim or sources/install.esd".into(),
                        };
                    }
                };

                let esp_guard = if let Some(ref esp_dev) = esp_part_dev {
                    match MountGuard::mount(esp_dev, &[], "esp") {
                        Ok(g) => Some(g),
                        Err(e) => {
                            return HelperMessage::Error {
                                code: "mount_esp_failed".into(),
                                message: format!("failed to mount ESP {}: {e}", esp_dev.display()),
                            };
                        }
                    }
                } else {
                    None
                };

                let esp_mount_path = esp_guard
                    .as_ref()
                    .map(|g| g.path().to_path_buf())
                    .unwrap_or_else(|| usb_mnt.path().to_path_buf());

                let wue = req.wue.clone().unwrap_or_default();
                let wim_index = wue.wim_edition_index.unwrap_or(1);
                let main_part_meta = layout
                    .partitions
                    .iter()
                    .find(|p| p.role == PartitionRole::MainData);
                let os_locator = match (req.partition_scheme, main_part_meta) {
                    (lufus_core::PartitionScheme::Gpt, Some(p)) => BcdPartitionLocator::Gpt {
                        disk_guid: layout.disk_guid,
                        partition_guid: p.gpt_part_guid,
                    },
                    (_, Some(p)) => BcdPartitionLocator::Mbr {
                        disk_signature: layout.mbr_signature,
                        partition_offset_bytes: p.start_lba * u64::from(layout.sector_size),
                    },
                    _ => BcdPartitionLocator::BootDevice,
                };

                emit_progress(writer, "wtg_apply", 65.0, "Applying Windows To Go image (wimlib + bcdboot + dism)...");
                if let Err(e) = setup_windows_to_go(&WindowsToGoOptions {
                    wim_path,
                    wim_index,
                    os_mount: usb_mnt.path().to_path_buf(),
                    esp_mount: esp_mount_path,
                    firmware: if esp_guard.is_some() {
                        FirmwareTarget::Uefi
                    } else {
                        FirmwareTarget::All
                    },
                    os_locator,
                    arch: "amd64".into(),
                    description: "Windows To Go".into(),
                    wue,
                }) {
                    return HelperMessage::Error {
                        code: "wtg_failed".into(),
                        message: e.to_string(),
                    };
                }

                if let Some(g) = esp_guard {
                    let _ = g.unmount();
                }
                let _ = iso_mnt.unmount();
                deploy_summary = " and deployed Windows To Go".into();
            } else {
                // Standard ISO deployment (Linux or Standard Windows)
                emit_progress(writer, "iso_copy", 12.0, "Copying ISO files to USB drive...");
                let copy_result = match MountGuard::mount(path, &["loop", "ro"], "iso") {
                    Ok(iso_mnt) => {
                        let res = copy_tree_with_progress(
                            iso_mnt.path(),
                            usb_mnt.path(),
                            |done, total, rel| {
                                let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
                                let pct = 12.0 + frac * 73.0; // 12% .. 85%
                                let done_mb = done as f64 / 1_048_576.0;
                                let total_mb = total as f64 / 1_048_576.0;
                                let msg = if rel == "done" {
                                    format!("Copied {total_mb:.1} MiB — finalizing...")
                                } else {
                                    format!("Copying ISO ({done_mb:.1} / {total_mb:.1} MiB): {rel}")
                                };
                                let _ = write_message(
                                    writer,
                                    &HelperMessage::Progress(ProgressEvent {
                                        stage: "iso_copy".into(),
                                        percent: pct,
                                        bytes_done: done,
                                        bytes_total: Some(total),
                                        message: msg,
                                    }),
                                );
                            },
                        );
                        let _ = iso_mnt.unmount();
                        res
                    }
                    Err(_) => {
                        // Fallback if loop mounting is unavailable
                        lufus_iso::extract_iso_to_dir(path, usb_mnt.path()).map(|()| (0, 0))
                    }
                };

                let (files_copied, bytes_copied) = match copy_result {
                    Ok(stats) => stats,
                    Err(e) => {
                        return HelperMessage::Error {
                            code: "iso_copy_failed".into(),
                            message: format!("failed to copy ISO contents: {e}"),
                        };
                    }
                };

                // Patch bootloader configs (volume label, RHEL inst.stage2=, persistence)
                emit_progress(writer, "fix_config", 86.0, "Patching bootloader configurations...");
                let effective_usb_label = sanitize_volume_label(req.filesystem, &req.volume_label);
                let mut modified_files = Vec::new();
                let fix_opts = FixConfigOptions {
                    iso_label: iso_report
                        .as_ref()
                        .map(|r| r.label.clone())
                        .unwrap_or_default(),
                    usb_label: effective_usb_label.clone(),
                    persistence_style: if req.extra_partitions.persistence_size_bytes > 0 {
                        iso_report
                            .as_ref()
                            .and_then(|r| r.persistence_style.clone())
                    } else {
                        None
                    },
                    is_rhel_netinst: false,
                };
                if let Ok(mut patched) = fix_configs_in_tree(usb_mnt.path(), &fix_opts) {
                    modified_files.append(&mut patched);
                }

                // Populate separate FAT32 EFI System Partition (e.g. for ext4 Linux ISOs)
                if let Some(ref esp_dev) = esp_part_dev {
                    emit_progress(writer, "esp_copy", 87.0, "Copying UEFI bootloaders to EFI System Partition...");
                    let esp_mnt = match MountGuard::mount(esp_dev, &[], "esp") {
                        Ok(g) => g,
                        Err(e) => {
                            return HelperMessage::Error {
                                code: "mount_esp_failed".into(),
                                message: format!("failed to mount ESP {}: {e}", esp_dev.display()),
                            };
                        }
                    };
                    let efi_src = if usb_mnt.path().join("EFI").is_dir() {
                        Some(usb_mnt.path().join("EFI"))
                    } else if usb_mnt.path().join("efi").is_dir() {
                        Some(usb_mnt.path().join("efi"))
                    } else {
                        None
                    };
                    if let Some(src_efi) = efi_src {
                        if let Err(e) = copy_tree_with_progress(&src_efi, &esp_mnt.path().join("EFI"), |_, _, _| {}) {
                            return HelperMessage::Error {
                                code: "esp_copy_failed".into(),
                                message: format!("failed to copy EFI bootloaders to ESP: {e}"),
                            };
                        }
                    }
                    if let Err(e) = esp_mnt.unmount() {
                        return HelperMessage::Error {
                            code: "unmount_esp_failed".into(),
                            message: format!("failed to unmount ESP {}: {e}", esp_dev.display()),
                        };
                    }
                }

                // Apply Linux pre-configuration (autoinstall / Kickstart / Preseed)
                if let Some(ref linux_cfg) = req.linux_preconfig {
                    emit_progress(
                        writer,
                        "linux_preconfig",
                        88.0,
                        "Writing Linux pre-configuration (user/root/Wi-Fi)...",
                    );
                    match apply_linux_preconfig(usb_mnt.path(), linux_cfg, &effective_usb_label) {
                        Ok(mut pre_mod) => modified_files.append(&mut pre_mod),
                        Err(e) => {
                            return HelperMessage::Error {
                                code: "linux_preconfig_failed".into(),
                                message: format!("failed to apply Linux pre-configuration: {e}"),
                            };
                        }
                    }
                }

                // Apply Standard Windows User Experience (WUE) customizations
                if let Some(ref wue) = req.wue {
                    emit_progress(
                        writer,
                        "wue",
                        92.0,
                        "Applying Windows User Experience customizations...",
                    );
                    if let Err(e) = apply_standard_install_customizations(
                        usb_mnt.path(),
                        wue,
                        "amd64",
                        resources_dir.as_deref(),
                        wue.bypass_tpm_ram_secureboot,
                    ) {
                        return HelperMessage::Error {
                            code: "wue_failed".into(),
                            message: format!("failed to apply Windows customizations: {e}"),
                        };
                    }
                    // Also place Autounattend.xml at the USB root for Windows Setup discovery
                    let xml = generate_unattend_xml(wue, "amd64", false);
                    let _ = std::fs::write(usb_mnt.path().join("Autounattend.xml"), xml);
                }

                // Update md5sum.txt if present and any files were patched
                if iso_report.as_ref().is_some_and(|r| r.has_md5sum) && !modified_files.is_empty() {
                    emit_progress(writer, "md5sum", 95.0, "Updating ISO md5sum.txt...");
                    let _ = update_md5sum_and_install_validator(
                        usb_mnt.path(),
                        &modified_files,
                        false,
                        resources_dir.as_deref(),
                    );
                }

                deploy_summary = if bytes_copied > 0 {
                    format!(
                        " and copied {} files ({:.1} MiB) from ISO",
                        files_copied,
                        bytes_copied as f64 / 1_048_576.0
                    )
                } else {
                    " and extracted ISO".into()
                };
            }

            emit_progress(writer, "sync", 90.0, "Flushing buffers to USB drive...");
            sync_with_progress(usb_mnt.path(), |frac, rem_mib| {
                let pct = 90.0 + frac * 9.0; // 90% .. 99%
                let msg = if rem_mib > 0.5 {
                    format!("Flushing buffers to USB drive ({rem_mib:.1} MiB remaining)...")
                } else {
                    "Unmounting USB drive...".into()
                };
                emit_progress(writer, "sync", pct, &msg);
            });
            if let Err(e) = usb_mnt.unmount() {
                return HelperMessage::Error {
                    code: "unmount_usb_failed".into(),
                    message: format!("failed to cleanly unmount {}: {e}", part_dev.display()),
                };
            }
        }
    }

    emit_progress(writer, "done", 100.0, "Operation completed.");
    HelperMessage::Completed {
        message: format!(
            "Partitioned and formatted {} ({} partition(s)){}",
            req.device_path.display(),
            layout.partitions.len(),
            deploy_summary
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
