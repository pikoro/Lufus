//! Standard Windows installation customizer (`appraiserres.dll`, Win11 24H2 `setup.exe` wrapper,
//! offline `SYSTEM` `LabConfig` patching) and full native Linux **Windows To Go** orchestrator.

use crate::unattend_gen::generate_unattend_xml;
use lufus_core::{Result, WueOptions};
use std::fs;
use std::path::{Path, PathBuf};
use win_bcd::{run_bcdboot, BcdBootOptions, BcdPartitionLocator, BcdStore, FirmwareTarget, RegHive, RegValue};
use win_dism::{apply_offline_unattend, apply_wim_image, OfflineUnattendRequest};

/// Patch an offline `Windows/System32/config/SYSTEM` hive (e.g. extracted from `boot.wim`)
/// to inject `Setup\LabConfig\Bypass{TPM,SecureBoot,RAM}Check = DWORD(1)`.
pub fn patch_system_hive_labconfig(system_hive_path: &Path) -> Result<()> {
    let mut hive = RegHive::open(system_hive_path)?;
    let lab = hive.root.ensure_path("Setup\\LabConfig");
    lab.set_value("BypassTPMCheck", RegValue::dword(1));
    lab.set_value("BypassSecureBootCheck", RegValue::dword(1));
    lab.set_value("BypassRAMCheck", RegValue::dword(1));
    hive.save(system_hive_path)
}

/// Apply standard Windows install customizations onto a mounted USB root:
/// - Zeroes `sources/appraiserres.dll` (backing up to `.bak`)
/// - Injects `resources/setup/setup_{x64,arm64}.exe` wrapper if `inject_setup_wrapper` is true
/// - Writes `sources/$OEM$/$$/Panther/unattend.xml`
pub fn apply_standard_install_customizations(
    usb_root: &Path,
    opts: &WueOptions,
    arch: &str,
    resources_dir: Option<&Path>,
    inject_setup_wrapper: bool,
) -> Result<()> {
    // 1. Replace appraiserres.dll with 0-byte placeholder
    let appr = usb_root.join("sources/appraiserres.dll");
    if appr.is_file() {
        let bak = usb_root.join("sources/appraiserres.bak");
        if !bak.exists() {
            fs::rename(&appr, &bak)?;
        }
        fs::write(&appr, b"")?;
    }

    // 2. Win11 24H2+ setup.exe wrapper (rename original setup.exe -> setup.dll)
    if inject_setup_wrapper {
        if let Some(res) = resources_dir {
            let setup_exe = usb_root.join("setup.exe");
            let setup_dll = usb_root.join("setup.dll");
            let wrapper_name = if arch.eq_ignore_ascii_case("arm64") {
                "setup/setup_arm64.exe"
            } else {
                "setup/setup_x64.exe"
            };
            let wrapper_src = res.join(wrapper_name);
            if setup_exe.is_file() && wrapper_src.is_file() && !setup_dll.exists() {
                fs::rename(&setup_exe, &setup_dll)?;
                fs::copy(&wrapper_src, &setup_exe)?;
            }
        }
    }

    // 3. Stage unattend.xml into sources/$OEM$/$$/Panther/unattend.xml
    let xml = generate_unattend_xml(opts, arch, false);
    let panther = usb_root.join("sources/$OEM$/$$/Panther");
    fs::create_dir_all(&panther)?;
    fs::write(panther.join("unattend.xml"), xml)?;

    Ok(())
}

#[derive(Debug, Clone)]
pub struct WindowsToGoOptions {
    /// Path to `install.wim` or `install.esd` (may be inside a loop-mounted ISO).
    pub wim_path: PathBuf,
    /// 1-based WIM edition index (e.g., 1 = Home, 6 = Pro).
    pub wim_index: u32,
    /// Mount point of the formatted target NTFS OS partition.
    pub os_mount: PathBuf,
    /// Mount point of the formatted target FAT32 EFI System Partition (or same as `os_mount` for MBR).
    pub esp_mount: PathBuf,
    /// Firmware target (`Uefi`, `Bios`, or `All`).
    pub firmware: FirmwareTarget,
    /// Partition locator for the OS volume (GPT Disk+Part GUIDs or MBR sig+offset).
    pub os_locator: BcdPartitionLocator,
    /// Target architecture (`"amd64"` or `"arm64"`).
    pub arch: String,
    /// Display name for the Windows Boot Manager entry.
    pub description: String,
    /// WUE customization flags (including `offline_internal_drives = true` for `SanPolicy=4`).
    pub wue: WueOptions,
}

/// Complete native Linux **Windows To Go** pipeline (mirrors Rufus `wue.c:SetupWinToGo()`):
/// 1. Applies `install.wim` index to `os_mount` via `wimlib-imagex`
/// 2. Deploys UEFI/BIOS boot files + fresh BCD hive via native `win_bcd::run_bcdboot`
/// 3. Disables WinRE (`bcdedit /set {default} recoveryenabled no`) via `BcdStore`
/// 4. Applies `offlineServicing` `SanPolicy=4` + `Panther/unattend.xml` via native `win_dism`
pub fn setup_windows_to_go(opts: &WindowsToGoOptions) -> Result<()> {
    // 1. Apply WIM image to NTFS OS partition
    apply_wim_image(&opts.wim_path, opts.wim_index, &opts.os_mount)?;

    // 2. Run native Linux `bcdboot`
    let bcd_res = run_bcdboot(&BcdBootOptions {
        windows_dir: opts.os_mount.join("Windows"),
        system_mount: opts.esp_mount.clone(),
        firmware: opts.firmware,
        bootex: opts.wue.use_ms2023_bootloaders,
        os_locator: opts.os_locator,
        boot_locator: BcdPartitionLocator::BootDevice,
        description: opts.description.clone(),
        locale: "en-US".into(),
    })?;

    // 3. Disable Windows Recovery Environment in generated BCD(s)
    for bcd_path in [bcd_res.uefi_bcd_path, bcd_res.bios_bcd_path]
        .into_iter()
        .flatten()
    {
        let mut store = BcdStore::open(&bcd_path)?;
        store.set_element_by_name("{default}", "recoveryenabled", "no")?;
        store.save(&bcd_path)?;
    }

    // 4. Generate unattend.xml & apply offlineServicing (SanPolicy=4) directly to SYSTEM hive
    let xml = generate_unattend_xml(&opts.wue, &opts.arch, true);
    let tmp_xml = opts.os_mount.join("Windows/Panther/unattend.xml");
    if let Some(p) = tmp_xml.parent() {
        fs::create_dir_all(p)?;
    }
    fs::write(&tmp_xml, xml)?;

    apply_offline_unattend(&OfflineUnattendRequest {
        windows_root: opts.os_mount.clone(),
        unattend_xml: tmp_xml,
    })?;

    Ok(())
}
