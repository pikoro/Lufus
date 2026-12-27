//! Phase 6: Native Linux Windows Registry (`regf`) hive engine, BCD store model,
//! and `bcdboot` UEFI/BIOS boot file deployer backing `bcdboot-cli`, `bcdedit-cli`,
//! `win-dism`, and `lufus-wue` (Windows To Go).

pub mod bcd;
pub mod deploy;
pub mod regf;

pub use bcd::{well_known, BcdObjectSummary, BcdPartitionLocator, BcdStore};
pub use deploy::{run_bcdboot, BcdBootOptions, BcdBootResult};
pub use regf::{RegHive, RegKey, RegValue, REG_BINARY, REG_DWORD, REG_MULTI_SZ, REG_QWORD, REG_SZ};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareTarget {
    Uefi,
    Bios,
    All,
}
