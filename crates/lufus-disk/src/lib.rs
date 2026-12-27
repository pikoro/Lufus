//! Phase 1–2: Linux block device discovery (`sysfs`), `IsHDD()` heuristics, host-disk safety
//! filtering, `/proc` locking-process detection, safe unmounting, `O_DIRECT` block I/O,
//! MBR/GPT partitioning, DD/compressed image writing, zero/fast-zero, badblocks, and VHD/VHDX.

pub mod badblocks;
pub mod block_io;
pub mod dd_write;
pub mod hdd_vs_ufd;
pub mod partition;
pub mod proc_locks;
pub mod safety;
pub mod sysfs;
pub mod vhd;

pub use badblocks::{run_badblocks, BadBlocksReport, DEFAULT_BLOCK_SIZE};
pub use block_io::{stream_write_double_buffered, AlignedBuffer, BlockDevice};
pub use dd_write::{detect_image_format, write_image_dd, zero_drive, ImageFormat};
pub use hdd_vs_ufd::score_hdd;
pub use partition::{apply_layout, clear_mbr_gpt, plan_layout, DiskLayout, PartitionRole};
pub use proc_locks::{find_locking_processes, unmount_disk_partitions, LockingProcess};
pub use safety::ProtectedDisks;
pub use sysfs::{build_safety_token, SysfsEnumerator};
pub use vhd::{
    build_fixed_vhd_footer, convert_with_qemu_img, is_fixed_vhd_footer, save_device_to_fixed_vhd,
};

use lufus_core::{DriveInfo, Result};

/// Trait for block device enumeration (allows mocking with loopback/virtual drives in tests).
pub trait DiskEnumerator {
    fn list_drives(
        &self,
        include_usb_hdds: bool,
        include_non_usb_removable: bool,
    ) -> Result<Vec<DriveInfo>>;
}
