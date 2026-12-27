//! Phase 5: Parallel multi-algorithm file hashing (MD5/SHA-1/SHA-256/SHA-512),
//! PE32/PE32+ Authenticode PE256 calculation, UEFI Secure Boot DBX/SBAT revocation checks,
//! and RSA-2048 PKCS#1 v1.5 SHA-256 signature verification.

pub mod hasher;
pub mod pe256;
pub mod revocation;
pub mod rsa_verify;

pub use hasher::{hash_file_parallel, to_hex, FileHashes};
pub use pe256::{inspect_pe, PeInfo};
pub use revocation::{
    check_efi_revocation, check_sbat_revocations, parse_dbx_efiauth2, EfiRevocationReport,
    RevocationReason,
};
pub use rsa_verify::verify_rsa_sha256_raw;
