use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Partition table scheme (mirrors Rufus `PARTITION_STYLE_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartitionScheme {
    Mbr,
    Gpt,
    SuperFloppy,
}

/// Target boot firmware (mirrors Rufus `BT_*` / target system selector).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetSystem {
    BiosOrUefiCsm,
    UefiNonCsm,
}

/// Supported target filesystems (adds native `Ext4` on Linux).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileSystem {
    Fat16,
    Fat32,
    LargeFat32,
    Ntfs,
    ExFat,
    Udf,
    Ext2,
    Ext3,
    Ext4,
}

/// Boot source selection (mirrors Rufus `BT_*`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BootSelection {
    NonBootable,
    FreeDos,
    DiskOrIsoImage { path: PathBuf },
    Syslinux4,
    Syslinux6,
    ReactOs,
    Grub2,
    Grub4Dos,
    UefiNtfs,
}

/// Windows installation mode (Standard vs Windows To Go).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowsImageOption {
    StandardInstallation,
    WindowsToGo,
}

/// Linux installation mode (Standard Live/Installer vs Pre-configured unattended).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxImageOption {
    StandardLiveOrInstaller,
    PreconfiguredUnattended,
}

/// Target Linux distro pre-configuration format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinuxDistroPreset {
    UbuntuKubuntuAutoinstall,
    DebianPreseed,
    FedoraKickstart,
    GenericCloudInit,
}

/// Linux pre-configuration options (user account, root password, Wi-Fi network).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxPreconfigOptions {
    pub distro: Option<LinuxDistroPreset>,
    pub username: Option<String>,
    pub user_password: Option<String>,
    pub root_password: Option<String>,
    pub wifi_ssid: Option<String>,
    pub wifi_password: Option<String>,
    pub hostname: Option<String>,
}

/// Windows User Experience (WUE) customization flags (mirrors `UNATTEND_*` in `wue.h`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WueOptions {
    pub bypass_tpm_ram_secureboot: bool,
    pub bypass_msa: bool,
    pub local_account_name: Option<String>,
    pub duplicate_regional_options: bool,
    pub disable_data_collection: bool,
    pub disable_bitlocker: bool,
    pub qol_enhancements: bool,
    pub use_ms2023_bootloaders: bool,
    pub offline_internal_drives: bool,
    pub enforce_s_mode: bool,
    pub wim_edition_index: Option<u32>,
}

/// Bad blocks test pattern mode (mirrors `badblocks.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadBlocksMode {
    OnePass,
    TwoPass,
    FourPassSlc,
    FourPassMlc,
    FourPassTlc,
}

/// USB speed classification (mirrors `dev.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsbSpeed {
    Unknown,
    Low,        // 1.5 Mbps
    Full,       // 12 Mbps
    High,       // 480 Mbps (USB 2.0)
    Super,      // 5 Gbps (USB 3.0/3.2 Gen 1)
    SuperPlus,  // 10 Gbps (USB 3.2 Gen 2)
    SuperPlus2, // 20 Gbps (USB 3.2 Gen 2x2)
    Usb4Gen3,   // 40 Gbps
    Usb4Gen4,   // 80 Gbps
}

/// Target block device descriptor (mirrors `RUFUS_DRIVE_INFO`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveInfo {
    /// Canonical Linux block device path, e.g. `/dev/sdb`.
    pub device_path: PathBuf,
    /// Stable verification token (serial / WWN / sysfs path) checked by `lufus-helper`.
    pub safety_token: String,
    pub model: String,
    pub vendor: String,
    pub serial: Option<String>,
    pub size_bytes: u64,
    pub logical_sector_size: u32,
    pub physical_sector_size: u32,
    pub is_removable: bool,
    pub is_usb: bool,
    pub is_uasp: bool,
    pub is_hdd_heuristic: bool,
    pub usb_speed: UsbSpeed,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub mounted_partitions: Vec<String>,
}

/// Extra partition flags (mirrors `XP_*` in `drive.h`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraPartitions {
    pub esp: bool,
    pub msr: bool,
    pub uefi_ntfs: bool,
    pub persistence_size_bytes: u64,
    pub bios_compat: bool,
}

/// Complete request to format/write a target drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatRequest {
    pub device_path: PathBuf,
    pub safety_token: String,
    pub boot_selection: BootSelection,
    pub partition_scheme: PartitionScheme,
    pub target_system: TargetSystem,
    pub filesystem: FileSystem,
    pub cluster_size: Option<u32>,
    pub volume_label: String,
    pub quick_format: bool,
    pub bad_blocks: Option<BadBlocksMode>,
    pub detect_fake_flash: bool,
    pub write_as_dd: bool,
    pub windows_option: Option<WindowsImageOption>,
    pub wue: Option<WueOptions>,
    #[serde(default)]
    pub linux_preconfig: Option<LinuxPreconfigOptions>,
    pub extra_partitions: ExtraPartitions,
}

/// Progress update emitted by long-running operations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub stage: String,
    pub percent: f32,
    pub bytes_done: u64,
    pub bytes_total: Option<u64>,
    pub message: String,
}
