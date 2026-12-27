//! Phase 3: Pure-Rust Large FAT32 formatter, Linux `mkfs.*` dispatcher, MBR/SBR/PBR boot
//! record writers, `FS_IOC_FIEMAP` + Syslinux installer, GRUB2/GRUB4DOS, and FreeDOS 1.4.

pub mod boot_records;
pub mod fat32;
pub mod freedos;
pub mod mkfs;
pub mod syslinux;

pub use boot_records::{
    patch_fat32_pbr, write_gpt_bios_notice, write_grub2, write_grub4dos, write_mbr_bootstrap,
};
pub use fat32::{compute_fat32_geometry, format_large_fat32, Fat32FormatOptions, Fat32Geometry};
pub use freedos::{deploy_freedos, detect_dos_locale_from_env, dos_locale_for_lang, DosLocaleConfig};
pub use mkfs::{format_partition_device, sanitize_volume_label, FormatPartitionOptions};
pub use syslinux::{install_syslinux, map_file_extents, FileExtent, SyslinuxVersion};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootRecordKind {
    Zeroed,
    RufusMbr,
    GptProtectiveMsg,
    Syslinux,
    Grub2,
    Grub4Dos,
    ReactOs,
    KolibriOs,
    Windows7,
}
