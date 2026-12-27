//! Phase 6: Windows User Experience (`Autounattend.xml`, `boot.wim` offline registry patching,
//! Win11 24H2 `setup.exe` wrapper, CA 2023 `EFI_EX`, and native Linux Windows To Go pipeline).

pub mod customizer;
pub mod unattend_gen;

pub use customizer::{
    apply_standard_install_customizations, patch_system_hive_labconfig, setup_windows_to_go,
    WindowsToGoOptions,
};
pub use lufus_core::{WindowsImageOption, WueOptions};
pub use unattend_gen::generate_unattend_xml;
