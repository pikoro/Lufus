//! Online UEFI Secure Boot DBX & SBAT revocation list synchronization
//! (mirrors Rufus `net.c:CheckForDBXUpdates()` and `stdlg.c:CheckForFidoThread()`).

use crate::downloader::{build_secure_client, download_bytes};
use lufus_core::Result;
use lufus_security::parse_dbx_efiauth2;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const DBX_BASE_URL: &str =
    "https://raw.githubusercontent.com/microsoft/secureboot_objects/main/PostSignedObjects/DBX";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevocationSyncResult {
    pub arch: String,
    pub saved_path: PathBuf,
    pub sha256_entries: usize,
}

/// Download and validate the latest Microsoft UEFI DBX revocation list for `arch`
/// (`x64`, `aarch64`, `ia32`, `arm`) into `cache_dir`.
pub fn fetch_microsoft_dbx(arch: &str, cache_dir: &Path) -> Result<RevocationSyncResult> {
    let lower = arch.to_ascii_lowercase();
    let remote_arch = match lower.as_str() {
        "x64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        "ia32" | "x86" => "x86",
        "arm" => "arm",
        other => other,
    };
    let url = format!("{DBX_BASE_URL}/{remote_arch}/DBXUpdate.bin");
    let client = build_secure_client()?;
    let bytes = download_bytes(&client, &url)?;

    // Validate the downloaded blob parses as a real EFI_VARIABLE_AUTHENTICATION_2 DBX list
    let parsed = parse_dbx_efiauth2(&bytes)?;

    fs::create_dir_all(cache_dir)?;
    let dst = cache_dir.join(format!("dbx_{arch}.efiauth2"));
    fs::write(&dst, &bytes)?;

    Ok(RevocationSyncResult {
        arch: arch.to_string(),
        saved_path: dst,
        sha256_entries: parsed.len(),
    })
}
