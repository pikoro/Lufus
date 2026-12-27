//! Microsoft FFU (Full Flash Update) header inspection groundwork.

use lufus_core::{LufusError, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FfuHeaderInfo {
    pub security_header_size: u32,
    pub chunk_size_kb: u32,
    pub catalog_size: u32,
    pub hash_table_size: u32,
}

/// Validate and parse the 32-byte FFU Security Header (`"SignedImage "` at offset 4).
pub fn inspect_ffu_header(path: &Path) -> Result<FfuHeaderInfo> {
    let mut f = File::open(path)?;
    let mut hdr = [0u8; 32];
    f.read_exact(&mut hdr)?;
    if &hdr[4..16] != b"SignedImage " {
        return Err(LufusError::InvalidArgument(
            "not a valid FFU image (missing 'SignedImage ' magic)".into(),
        ));
    }
    Ok(FfuHeaderInfo {
        security_header_size: u32::from_le_bytes(hdr[0..4].try_into().unwrap()),
        chunk_size_kb: u32::from_le_bytes(hdr[16..20].try_into().unwrap()),
        catalog_size: u32::from_le_bytes(hdr[24..28].try_into().unwrap()),
        hash_table_size: u32::from_le_bytes(hdr[28..32].try_into().unwrap()),
    })
}
