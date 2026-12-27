//! Phase 7: HTTPS-strict downloader (`reqwest` + `rustls`), RSA-2048 signed asset verification,
//! UEFI DBX/SBAT revocation list sync, and native Rust Fido ISO catalog.

pub mod downloader;
pub mod fido;
pub mod revocation_sync;

pub use downloader::{
    build_secure_client, download_bytes, download_signed_bytes, download_to_file, ensure_https,
};
pub use fido::{default_catalog_families, CatalogArch, CatalogCategory, IsoCatalogEntry};
pub use revocation_sync::{fetch_microsoft_dbx, RevocationSyncResult};
