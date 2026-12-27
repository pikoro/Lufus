//! Phase 4: ISO-9660/UDF scanner & extractor, Rufus distro/bootloader heuristics,
//! `fix_config` bootloader config patcher, `md5sum.txt` + `uefi-md5sum` updater,
//! and `xorriso` ISO creation.

pub mod extract;
pub mod fix_config;
pub mod md5_validate;
pub mod scanner;

pub use extract::{create_iso_from_dir, extract_iso_to_dir};
pub use fix_config::{escape_label_spaces, fix_configs_in_tree, patch_config_text, FixConfigOptions};
pub use md5_validate::{compute_file_md5, update_md5sum_and_install_validator};
pub use scanner::{analyze_entries, scan_iso, IsoEntry, IsoReport};
