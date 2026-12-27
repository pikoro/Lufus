//! Shared GUI view-model & state controller connecting `lufus-core`, `lufus-disk`,
//! `lufus-iso`, `lufus-security`, and `lufus-ipc`.

use crate::i18n::{detect_system_locale, Catalog};
use lufus_core::assets::find_resources_dir;
use lufus_core::{
    BootSelection, DriveInfo, ExtraPartitions, FileSystem, FormatRequest, LinuxDistroPreset,
    LinuxImageOption, LinuxPreconfigOptions, PartitionScheme, Settings, TargetSystem,
    WindowsImageOption, WueOptions,
};
use lufus_disk::{plan_layout, DiskEnumerator, PartitionRole, SysfsEnumerator};
use lufus_ipc::{read_message, write_message, HelperMessage, HelperRequest};
use lufus_iso::{scan_iso, IsoReport};
use lufus_security::{hash_file_parallel, FileHashes};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone)]
pub struct GuiState {
    pub settings: Settings,
    pub catalog: Catalog,
    pub drives: Vec<DriveInfo>,
    pub selected_drive_idx: Option<usize>,
    pub selected_iso: Option<PathBuf>,
    pub iso_report: Option<IsoReport>,
    pub partition_scheme: PartitionScheme,
    pub target_system: TargetSystem,
    pub filesystem: FileSystem,
    pub volume_label: String,
    pub quick_format: bool,
    pub dry_run: bool,
    pub windows_option: WindowsImageOption,
    pub linux_option: LinuxImageOption,
    pub wue: WueOptions,
    pub linux_preconfig: LinuxPreconfigOptions,
    pub log_lines: Vec<String>,
}

impl Default for GuiState {
    fn default() -> Self {
        let settings = Settings::resolve_path()
            .ok()
            .and_then(|p| Settings::load_from(&p).ok())
            .unwrap_or_default();

        let active_locale = settings
            .locale
            .as_deref()
            .unwrap_or_else(|| detect_system_locale().code);
        let res_dir = find_resources_dir();
        let catalog = Catalog::load_for_locale(active_locale, res_dir.as_deref());

        Self {
            settings,
            catalog,
            drives: Vec::new(),
            selected_drive_idx: None,
            selected_iso: None,
            iso_report: None,
            partition_scheme: PartitionScheme::Gpt,
            target_system: TargetSystem::UefiNonCsm,
            filesystem: FileSystem::Ntfs,
            volume_label: "LUFUS".into(),
            quick_format: true,
            dry_run: false,
            windows_option: WindowsImageOption::StandardInstallation,
            linux_option: LinuxImageOption::StandardLiveOrInstaller,
            wue: WueOptions {
                bypass_tpm_ram_secureboot: true,
                bypass_msa: true,
                disable_data_collection: true,
                disable_bitlocker: true,
                offline_internal_drives: true,
                ..Default::default()
            },
            linux_preconfig: LinuxPreconfigOptions {
                distro: Some(LinuxDistroPreset::UbuntuKubuntuAutoinstall),
                ..Default::default()
            },
            log_lines: Vec::new(),
        }
    }
}

impl GuiState {
    pub fn tr<'a>(&'a self, key: &'a str) -> &'a str {
        self.catalog.tr(key)
    }

    /// Switch active language (`None` = system default) and persist to `config.toml`.
    pub fn set_language(&mut self, locale_override: Option<String>, persist: bool) {
        self.settings.locale = locale_override.clone();
        let effective = locale_override
            .as_deref()
            .unwrap_or_else(|| detect_system_locale().code);
        let res_dir = find_resources_dir();
        self.catalog = Catalog::load_for_locale(effective, res_dir.as_deref());
        if persist {
            if let Ok(path) = Settings::resolve_path() {
                let _ = self.settings.save_to(&path);
            }
        }
    }

    pub fn log(&mut self, msg: impl Into<String>) {
        self.log_lines.push(msg.into());
    }

    pub fn refresh_drives(&mut self) {
        let enumerator = SysfsEnumerator::new();
        match enumerator.list_drives(
            self.settings.enable_usb_hdds,
            self.settings.enable_non_usb_removable,
        ) {
            Ok(list) => {
                self.drives = list;
                self.selected_drive_idx = if self.drives.is_empty() { None } else { Some(0) };
                self.log(format!("Found {} eligible target device(s).", self.drives.len()));
            }
            Err(e) => {
                self.log(format!("Drive enumeration error: {e}"));
            }
        }
    }

    pub fn is_windows_iso(&self) -> bool {
        self.iso_report
            .as_ref()
            .is_some_and(|r| r.has_win_install_wim || r.has_boot_wim)
    }

    pub fn is_linux_iso(&self) -> bool {
        self.iso_report.is_some() && !self.is_windows_iso()
    }

    pub fn select_iso(&mut self, path: PathBuf) {
        self.log(format!("Scanning ISO: {}", path.display()));
        match scan_iso(&path) {
            Ok(rep) => {
                if !rep.label.is_empty() {
                    self.volume_label = rep.label.clone();
                }

                // Auto-select appropriate filesystem & distro preset based on ISO type
                let is_win = rep.has_win_install_wim || rep.has_boot_wim;
                if is_win {
                    self.filesystem = if rep.has_large_file_gt_4gb {
                        FileSystem::Ntfs
                    } else {
                        FileSystem::LargeFat32
                    };
                } else {
                    // Linux / UEFI ISOs: default to ext4 + FAT32 ESP (supports >4 GiB squashfs,
                    // native GRUB2 ext2/ext4 driver, native initramfs support, and Secure Boot)
                    self.filesystem = FileSystem::Ext4;
                    let lbl = rep.label.to_ascii_lowercase();
                    self.linux_preconfig.distro = Some(if lbl.contains("fedora") {
                        LinuxDistroPreset::FedoraKickstart
                    } else if lbl.contains("debian") {
                        LinuxDistroPreset::DebianPreseed
                    } else if lbl.contains("ubuntu") || lbl.contains("kubuntu") || lbl.contains("mint") {
                        LinuxDistroPreset::UbuntuKubuntuAutoinstall
                    } else {
                        LinuxDistroPreset::GenericCloudInit
                    });
                }

                self.log(format!(
                    "ISO '{}' scanned: {} files, EFI={:?}, WinInstall={}, auto FS={:?}",
                    rep.label, rep.file_count, rep.efi_arches, rep.has_win_install_wim, self.filesystem
                ));
                self.iso_report = Some(rep);
                self.selected_iso = Some(path);
            }
            Err(e) => {
                self.log(format!("ISO scan failed: {e}"));
            }
        }
    }

    pub fn compute_selected_iso_hashes(&self, include_sha512: bool) -> Option<FileHashes> {
        let iso = self.selected_iso.as_deref()?;
        let cancel = AtomicBool::new(false);
        hash_file_parallel(iso, include_sha512, &cancel, |_, _| {}).ok()
    }

    /// Build a `FormatRequest` for `lufus-helper` from the current GUI selections.
    pub fn build_format_request(&self) -> Option<FormatRequest> {
        let drive = self.drives.get(self.selected_drive_idx?)?;
        let is_wtg = self.windows_option == WindowsImageOption::WindowsToGo;
        let is_windows_iso = self
            .iso_report
            .as_ref()
            .is_some_and(|r| r.has_win_install_wim);

        let boot_selection = match &self.selected_iso {
            Some(path) => BootSelection::DiskOrIsoImage { path: path.clone() },
            None => BootSelection::NonBootable,
        };

        let needs_linux_esp = self.selected_iso.is_some()
            && !is_wtg
            && matches!(
                self.filesystem,
                FileSystem::Ext2 | FileSystem::Ext3 | FileSystem::Ext4
            );
        let extra_partitions = ExtraPartitions {
            esp: (is_wtg && self.partition_scheme == PartitionScheme::Gpt) || needs_linux_esp,
            msr: is_wtg && self.partition_scheme == PartitionScheme::Gpt,
            uefi_ntfs: self.selected_iso.is_some()
                && !is_wtg
                && matches!(self.filesystem, FileSystem::Ntfs | FileSystem::ExFat),
            persistence_size_bytes: 0,
            bios_compat: false,
        };

        Some(FormatRequest {
            device_path: drive.device_path.clone(),
            safety_token: drive.safety_token.clone(),
            boot_selection,
            partition_scheme: self.partition_scheme,
            target_system: self.target_system,
            filesystem: self.filesystem,
            cluster_size: None,
            volume_label: self.volume_label.clone(),
            quick_format: self.quick_format,
            bad_blocks: None,
            detect_fake_flash: false,
            write_as_dd: self
                .iso_report
                .as_ref()
                .is_some_and(|r| r.disable_iso_mode),
            windows_option: is_windows_iso.then_some(self.windows_option),
            wue: is_windows_iso.then(|| self.wue.clone()),
            linux_preconfig: (self.is_linux_iso()
                && self.linux_option == LinuxImageOption::PreconfiguredUnattended)
                .then(|| self.linux_preconfig.clone()),
            extra_partitions,
        })
    }

    /// Generate a detailed, human-readable dry-run plan showing the exact target device,
    /// computed partition layout, commands, and `unattend.xml` without touching any disk.
    pub fn build_dry_run_plan(&self, req: &FormatRequest) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(2048);
        let drive = self.selected_drive_idx.and_then(|i| self.drives.get(i));

        let _ = writeln!(out, "=== LUFUS DRY RUN (NO CHANGES WILL BE WRITTEN) ===\n");
        if let Some(d) = drive {
            let gib = d.size_bytes as f64 / 1_073_741_824.0;
            let _ = writeln!(out, "Target Device:  {}", d.device_path.display());
            let _ = writeln!(out, "Vendor / Model: {} {} ({:.2} GiB)", d.vendor, d.model, gib);
            let _ = writeln!(
                out,
                "Serial:         {}",
                d.serial.as_deref().unwrap_or("(none)")
            );
            let _ = writeln!(out, "Safety Token:   {}", d.safety_token);
            let _ = writeln!(out, "Sector Size:    {}B logical / {}B physical", d.logical_sector_size, d.physical_sector_size);
            let _ = writeln!(out, "Current Mounts: {:?}", d.mounted_partitions);
        } else {
            let _ = writeln!(out, "Target Device:  {}", req.device_path.display());
        }

        let _ = writeln!(out, "\n--- Step 1: Safety & Unmount ---");
        let _ = writeln!(
            out,
            "# Verify {} is not a protected host OS disk and matches safety token '{}'",
            req.device_path.display(),
            req.safety_token
        );
        if let Some(d) = drive {
            if d.mounted_partitions.is_empty() {
                let _ = writeln!(out, "# No mounted partitions to unmount");
            } else {
                for mnt in &d.mounted_partitions {
                    let _ = writeln!(out, "umount {:?}", mnt);
                }
            }
        }

        if req.write_as_dd {
            if let BootSelection::DiskOrIsoImage { path } = &req.boot_selection {
                let _ = writeln!(out, "\n--- Step 2: DD Raw Image Write ---");
                let _ = writeln!(
                    out,
                    "lufus write-dd {:?} {} --direct",
                    path.display(),
                    req.device_path.display()
                );
            }
            return out;
        }

        let _ = writeln!(
            out,
            "\n--- Step 2: Partition Table ({:?}) ---",
            req.partition_scheme
        );
        let disk_bytes = drive.map_or(32 * 1024 * 1024 * 1024, |d| d.size_bytes);
        let sector_size = drive.map_or(512, |d| d.logical_sector_size);

        let layout = plan_layout(
            req.partition_scheme,
            disk_bytes,
            sector_size,
            req.filesystem,
            &req.extra_partitions,
            false,
        );

        let part_dev = |idx: u8| -> String {
            let s = req.device_path.to_string_lossy();
            if s.chars().last().is_some_and(|c| c.is_ascii_digit()) {
                format!("{s}p{idx}")
            } else {
                format!("{s}{idx}")
            }
        };

        match &layout {
            Ok(l) => {
                let _ = writeln!(
                    out,
                    "# Clear MBR/GPT head & backup tail on {}",
                    req.device_path.display()
                );
                for p in &l.partitions {
                    let mb = p.size_bytes(l.sector_size) as f64 / 1_048_576.0;
                    let _ = writeln!(
                        out,
                        "  {}  role={:?}  start_lba={}  size={:.1} MiB  name={:?}",
                        part_dev(p.index),
                        p.role,
                        p.start_lba,
                        mb,
                        p.gpt_name
                    );
                }
                let _ = writeln!(out, "udevadm settle --timeout=10");

                let _ = writeln!(out, "\n--- Step 3: Filesystem Formatting ---");
                for p in &l.partitions {
                    let pdev = part_dev(p.index);
                    match p.role {
                        PartitionRole::Esp => {
                            let _ = writeln!(out, "mkfs.fat -F 32 -n ESP {pdev}");
                        }
                        PartitionRole::MainData => {
                            let cmd = match req.filesystem {
                                FileSystem::Ntfs => format!(
                                    "mkfs.ntfs -F {} -L {:?} {pdev}",
                                    if req.quick_format { "-Q" } else { "" },
                                    req.volume_label
                                ),
                                FileSystem::LargeFat32 => format!(
                                    "# internal pure-Rust Large FAT32 formatter on {pdev} (label={:?})",
                                    req.volume_label
                                ),
                                FileSystem::Fat32 => {
                                    format!("mkfs.fat -F 32 -n {:?} {pdev}", req.volume_label)
                                }
                                FileSystem::Fat16 => {
                                    format!("mkfs.fat -F 16 -n {:?} {pdev}", req.volume_label)
                                }
                                FileSystem::ExFat => {
                                    format!("mkfs.exfat -L {:?} {pdev}", req.volume_label)
                                }
                                FileSystem::Udf => {
                                    format!("mkfs.udf -l {:?} {pdev}", req.volume_label)
                                }
                                FileSystem::Ext2 => {
                                    format!("mke2fs -t ext2 -F -L {:?} {pdev}", req.volume_label)
                                }
                                FileSystem::Ext3 => {
                                    format!("mke2fs -t ext3 -F -L {:?} {pdev}", req.volume_label)
                                }
                                FileSystem::Ext4 => {
                                    format!("mke2fs -t ext4 -F -L {:?} {pdev}", req.volume_label)
                                }
                            };
                            let _ = writeln!(out, "{cmd}");
                        }
                        PartitionRole::UefiNtfs => {
                            let _ = writeln!(
                                out,
                                "# Write embedded resources/uefi/uefi-ntfs.img raw to {pdev}"
                            );
                        }
                        PartitionRole::Msr => {
                            let _ = writeln!(out, "# Microsoft Reserved Partition ({pdev}, unformatted)");
                        }
                        PartitionRole::Persistence => {
                            let _ = writeln!(
                                out,
                                "mke2fs -t ext4 -F -L persistence -d <persistence.conf> {pdev}"
                            );
                        }
                        PartitionRole::BiosCompat => {
                            let _ = writeln!(out, "# Rufus BIOS compatibility partition ({pdev})");
                        }
                    }
                }
            }
            Err(e) => {
                let _ = writeln!(out, "# Partition layout error: {e}");
            }
        }

        if let BootSelection::DiskOrIsoImage { path } = &req.boot_selection {
            let _ = writeln!(out, "\n--- Step 4: Bootable Media Deployment ---");
            if req.windows_option == Some(WindowsImageOption::WindowsToGo) {
                let bootex_flag = if req.wue.as_ref().is_some_and(|w| w.use_ms2023_bootloaders) {
                    " --bootex"
                } else {
                    ""
                };
                let _ = writeln!(out, "mount -o loop,ro {:?} /tmp/lufus_iso", path.display());
                let _ = writeln!(
                    out,
                    "dism apply-image --image-file /tmp/lufus_iso/sources/install.wim --index 1 --apply-dir /tmp/lufus_os"
                );
                let _ = writeln!(
                    out,
                    "bcdboot /tmp/lufus_os/Windows -f UEFI -s /tmp/lufus_esp{bootex_flag} -v"
                );
                let _ = writeln!(
                    out,
                    "bcdedit --store /tmp/lufus_esp/EFI/Microsoft/Boot/BCD set '{{default}}' recoveryenabled no"
                );
                let _ = writeln!(
                    out,
                    "dism apply-unattend --image /tmp/lufus_os --unattend /tmp/lufus_os/Windows/Panther/unattend.xml"
                );
            } else {
                let _ = writeln!(
                    out,
                    "xorriso -osirrox on -indev {:?} -extract / /tmp/lufus_main",
                    path.display()
                );
            }
        }

        if let Some(wue) = &req.wue {
            let is_wtg = req.windows_option == Some(WindowsImageOption::WindowsToGo);
            let xml = lufus_wue::generate_unattend_xml(wue, "amd64", is_wtg);
            let _ = writeln!(out, "\n--- Generated unattend.xml Preview ---");
            out.push_str(&xml);
        }

        if self.is_linux_iso() && self.linux_option == LinuxImageOption::PreconfiguredUnattended {
            let _ = writeln!(out, "\n--- Generated Linux Pre-Configuration Preview ---");
            out.push_str(&self.generate_linux_preconfig_preview());
        }

        out
    }

    /// Generate distro-appropriate unattended/cloud-init/Kickstart/preseed configuration
    /// for Linux ISOs (user account, root password, Wi-Fi network).
    pub fn generate_linux_preconfig_preview(&self) -> String {
        use std::fmt::Write as _;
        let cfg = &self.linux_preconfig;
        let preset = cfg
            .distro
            .unwrap_or(LinuxDistroPreset::UbuntuKubuntuAutoinstall);
        let user = cfg.username.as_deref().unwrap_or("linuxuser");
        let host = cfg.hostname.as_deref().unwrap_or("lufus-linux");
        let mut s = String::new();

        match preset {
            LinuxDistroPreset::UbuntuKubuntuAutoinstall | LinuxDistroPreset::GenericCloudInit => {
                let _ = writeln!(s, "# File: /autoinstall.yaml (or /nocloud/user-data)");
                let _ = writeln!(s, "#cloud-config");
                let _ = writeln!(s, "autoinstall:");
                let _ = writeln!(s, "  version: 1");
                let _ = writeln!(s, "  identity:");
                let _ = writeln!(s, "    hostname: {host}");
                let _ = writeln!(s, "    username: {user}");
                if let Some(pw) = cfg.user_password.as_deref().filter(|p| !p.is_empty()) {
                    let _ = writeln!(s, "    password: \"{pw}\"  # hashed with mkpasswd -m sha-512 on write");
                }
                if let Some(rpw) = cfg.root_password.as_deref().filter(|p| !p.is_empty()) {
                    let _ = writeln!(s, "  user-data:");
                    let _ = writeln!(s, "    chpasswd:");
                    let _ = writeln!(s, "      expire: false");
                    let _ = writeln!(s, "      list:");
                    let _ = writeln!(s, "        - root:{rpw}");
                }
                if let Some(ssid) = cfg.wifi_ssid.as_deref().filter(|w| !w.is_empty()) {
                    let psk = cfg.wifi_password.as_deref().unwrap_or("");
                    let _ = writeln!(s, "  network:");
                    let _ = writeln!(s, "    version: 2");
                    let _ = writeln!(s, "    wifis:");
                    let _ = writeln!(s, "      wl*:");
                    let _ = writeln!(s, "        dhcp4: true");
                    let _ = writeln!(s, "        access-points:");
                    let _ = writeln!(s, "          \"{ssid}\":");
                    if !psk.is_empty() {
                        let _ = writeln!(s, "            password: \"{psk}\"");
                    }
                }
            }
            LinuxDistroPreset::FedoraKickstart => {
                let _ = writeln!(s, "# File: /ks.cfg (Fedora Anaconda Kickstart)");
                let _ = writeln!(s, "network --hostname={host}");
                if let Some(rpw) = cfg.root_password.as_deref().filter(|p| !p.is_empty()) {
                    let _ = writeln!(s, "rootpw --plaintext {rpw}");
                }
                let pw_arg = cfg
                    .user_password
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .map(|p| format!(" --password={p} --plaintext"))
                    .unwrap_or_default();
                let _ = writeln!(s, "user --name={user} --groups=wheel{pw_arg}");
                if let Some(ssid) = cfg.wifi_ssid.as_deref().filter(|w| !w.is_empty()) {
                    let psk = cfg.wifi_password.as_deref().unwrap_or("");
                    let _ = writeln!(s, "%post");
                    let _ = writeln!(
                        s,
                        "nmcli dev wifi connect \"{ssid}\" password \"{psk}\" || true"
                    );
                    let _ = writeln!(s, "%end");
                }
            }
            LinuxDistroPreset::DebianPreseed => {
                let _ = writeln!(s, "# File: /preseed.cfg (Debian Installer Preseed)");
                let _ = writeln!(s, "d-i netcfg/get_hostname string {host}");
                let _ = writeln!(s, "d-i passwd/user-fullname string {user}");
                let _ = writeln!(s, "d-i passwd/username string {user}");
                if let Some(pw) = cfg.user_password.as_deref().filter(|p| !p.is_empty()) {
                    let _ = writeln!(s, "d-i passwd/user-password password {pw}");
                    let _ = writeln!(s, "d-i passwd/user-password-again password {pw}");
                }
                if let Some(rpw) = cfg.root_password.as_deref().filter(|p| !p.is_empty()) {
                    let _ = writeln!(s, "d-i passwd/root-password password {rpw}");
                    let _ = writeln!(s, "d-i passwd/root-password-again password {rpw}");
                }
                if let Some(ssid) = cfg.wifi_ssid.as_deref().filter(|w| !w.is_empty()) {
                    let psk = cfg.wifi_password.as_deref().unwrap_or("");
                    let _ = writeln!(s, "d-i netcfg/wireless_essid string {ssid}");
                    if !psk.is_empty() {
                        let _ = writeln!(s, "d-i netcfg/wireless_security_type select wpa");
                        let _ = writeln!(s, "d-i netcfg/wireless_wpa string {psk}");
                    }
                }
            }
        }
        s
    }
}

/// Invoke `lufus-helper` via `pkexec` (Polkit elevation) and stream `HelperMessage` events.
pub fn run_privileged_helper<F>(
    helper_path: &Path,
    request: &HelperRequest,
    mut on_message: F,
) -> std::io::Result<()>
where
    F: FnMut(HelperMessage),
{
    let mut child = Command::new("pkexec")
        .arg(helper_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    write_message(&mut stdin, request).map_err(|e| std::io::Error::other(e.to_string()))?;
    drop(stdin);

    while let Ok(msg) = read_message::<_, HelperMessage>(&mut stdout) {
        let is_terminal = matches!(msg, HelperMessage::Completed { .. } | HelperMessage::Error { .. });
        on_message(msg);
        if is_terminal {
            break;
        }
    }

    let _ = child.wait();
    Ok(())
}
