//! UEFI Secure Boot revocation engine (ported from Rufus 4.16 `src/hash.c` & `src/efi.h`):
//! - Microsoft UEFI DBX (`EFI_VARIABLE_AUTHENTICATION_2` + `EFI_SIGNATURE_LIST` SHA-256 hashes)
//! - Linux SBAT (`.sbat` CSV generation check against `sbat_level.txt`)

use crate::pe256::{inspect_pe, PeInfo};
use lufus_core::{LufusError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// `EFI_CERT_SHA256_GUID` = `c1c41626-504c-4092-aca9-41f936934328` (mixed-endian on disk).
const EFI_CERT_SHA256_GUID: [u8; 16] = [
    0x26, 0x16, 0xc4, 0xc1, 0x4c, 0x50, 0x92, 0x40, 0xac, 0xa9, 0x41, 0xf9, 0x36, 0x93, 0x43, 0x28,
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevocationReason {
    UefiDbx,
    MicrosoftSsp,
    LinuxSbat { component: String, found: u32, required: u32 },
    MicrosoftSvn,
    RevokedAuthority,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EfiRevocationReport {
    pub pe256_hex: String,
    pub is_pe64: bool,
    pub has_authenticode_sig: bool,
    pub revocations: Vec<RevocationReason>,
}

impl EfiRevocationReport {
    pub fn is_revoked(&self) -> bool {
        !self.revocations.is_empty()
    }
}

/// Parse a Microsoft `dbx_<arch>.efiauth2` (EFI_VARIABLE_AUTHENTICATION_2) blob and extract
/// all revoked SHA-256 PE256 hashes.
pub fn parse_dbx_efiauth2(data: &[u8]) -> Result<HashSet<[u8; 32]>> {
    // EFI_VARIABLE_AUTHENTICATION_2 layout:
    //   EFI_TIME TimeStamp (16 bytes)
    //   WIN_CERTIFICATE_UEFI_GUID AuthInfo:
    //     dwLength (u32 LE) — total length of AuthInfo including dwLength itself
    if data.len() < 24 {
        return Err(LufusError::InvalidArgument("DBX blob too small".into()));
    }
    let auth_len = u32::from_le_bytes(data[16..20].try_into().unwrap()) as usize;
    let mut pos = 16usize
        .checked_add(auth_len)
        .ok_or_else(|| LufusError::InvalidArgument("invalid DBX AuthInfo length".into()))?;
    if pos > data.len() {
        return Err(LufusError::InvalidArgument(
            "DBX AuthInfo length exceeds blob size".into(),
        ));
    }

    let mut hashes = HashSet::new();

    // Parse consecutive EFI_SIGNATURE_LIST structures:
    //   SignatureType (16B GUID)
    //   SignatureListSize (u32 LE)
    //   SignatureHeaderSize (u32 LE)
    //   SignatureSize (u32 LE)
    while pos + 28 <= data.len() {
        let sig_type = &data[pos..pos + 16];
        let list_size = u32::from_le_bytes(data[pos + 16..pos + 20].try_into().unwrap()) as usize;
        let hdr_size = u32::from_le_bytes(data[pos + 20..pos + 24].try_into().unwrap()) as usize;
        let sig_size = u32::from_le_bytes(data[pos + 24..pos + 28].try_into().unwrap()) as usize;

        if list_size < 28 || pos + list_size > data.len() {
            break;
        }

        if sig_type == EFI_CERT_SHA256_GUID && sig_size == 48 {
            // Each EFI_SIGNATURE_DATA = 16B SignatureOwner GUID + 32B SHA-256 hash
            let mut entry_pos = pos + 28 + hdr_size;
            let list_end = pos + list_size;
            while entry_pos + 48 <= list_end {
                let mut hash = [0u8; 32];
                hash.copy_from_slice(&data[entry_pos + 16..entry_pos + 48]);
                hashes.insert(hash);
                entry_pos += 48;
            }
        }

        pos += list_size;
    }

    Ok(hashes)
}

/// Check a PE binary's `.sbat` CSV against a `sbat_level.txt` revocation policy.
pub fn check_sbat_revocations(pe_sbat_csv: &str, sbat_level_csv: &str) -> Vec<RevocationReason> {
    let mut min_gen: HashMap<String, u32> = HashMap::new();
    for line in sbat_level_csv.lines() {
        let parts: Vec<&str> = line.trim().split(',').collect();
        if parts.len() >= 2 {
            if let Ok(gen_num) = parts[1].trim().parse::<u32>() {
                min_gen.insert(parts[0].trim().to_ascii_lowercase(), gen_num);
            }
        }
    }

    let mut revoked = Vec::new();
    for line in pe_sbat_csv.lines() {
        let parts: Vec<&str> = line.trim().split(',').collect();
        if parts.len() >= 2 {
            let comp = parts[0].trim().to_ascii_lowercase();
            if let (Ok(found), Some(&required)) = (parts[1].trim().parse::<u32>(), min_gen.get(&comp))
            {
                if found < required {
                    revoked.push(RevocationReason::LinuxSbat {
                        component: comp,
                        found,
                        required,
                    });
                }
            }
        }
    }
    revoked
}

/// Evaluate a PE EFI binary against UEFI DBX hashes and an optional SBAT revocation policy.
pub fn check_efi_revocation(
    pe_bytes: &[u8],
    dbx_hashes: Option<&HashSet<[u8; 32]>>,
    sbat_level_csv: Option<&str>,
) -> Result<EfiRevocationReport> {
    let info: PeInfo = inspect_pe(pe_bytes)?;
    let mut revocations = Vec::new();

    if let Some(dbx) = dbx_hashes {
        if dbx.contains(&info.pe256) {
            revocations.push(RevocationReason::UefiDbx);
        }
    }

    if let (Some(pe_sbat), Some(policy)) = (info.sbat_csv.as_deref(), sbat_level_csv) {
        revocations.extend(check_sbat_revocations(pe_sbat, policy));
    }

    Ok(EfiRevocationReport {
        pe256_hex: crate::hasher::to_hex(&info.pe256),
        is_pe64: info.is_pe64,
        has_authenticode_sig: info.has_authenticode_sig,
        revocations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lufus_core::assets::find_resources_dir;

    #[test]
    fn parses_real_bundled_dbx_x64_and_verifies_bootx64_is_not_revoked() {
        let Some(res) = find_resources_dir() else {
            return;
        };
        let dbx_bytes = std::fs::read(res.join("dbx/dbx_x64.efiauth2")).unwrap();
        let dbx = parse_dbx_efiauth2(&dbx_bytes).unwrap();
        // Real Microsoft DBX x64 contains hundreds of revoked SHA-256 hashes
        assert!(dbx.len() > 100, "expected >100 DBX hashes, got {}", dbx.len());

        let efi_bytes = std::fs::read(res.join("md5/bootx64.efi")).unwrap();
        let report = check_efi_revocation(&efi_bytes, Some(&dbx), None).unwrap();
        assert!(!report.is_revoked());
    }

    #[test]
    fn detects_sbat_revocation() {
        let pe_sbat = "sbat,1,SBAT Version\ngrub,2,Free Software Foundation\n";
        let policy = "sbat,1,2024010900\ngrub,4\n";
        let rev = check_sbat_revocations(pe_sbat, policy);
        assert_eq!(
            rev,
            vec![RevocationReason::LinuxSbat {
                component: "grub".into(),
                found: 2,
                required: 4
            }]
        );
    }
}
