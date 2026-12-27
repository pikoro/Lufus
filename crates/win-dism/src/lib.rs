//! Phase 6: Native Linux offline Windows servicing (`/Apply-Unattend`), WIM operations
//! (`wimlib-imagex`), and FFU header inspection backing `dism-cli` and `lufus-wue`.

pub mod ffu;
pub mod unattend;
pub mod wim;

pub use ffu::{inspect_ffu_header, FfuHeaderInfo};
pub use unattend::{apply_offline_unattend, OfflineServicingReport, OfflineUnattendRequest};
pub use wim::{apply_wim_image, extract_wim_file, get_wim_info, split_wim, update_wim_add_file};
