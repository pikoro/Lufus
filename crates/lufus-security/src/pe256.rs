//! Pure-Rust PE32 / PE32+ parser, Microsoft Authenticode PE256 SHA-256 calculator
//! (exact algorithm from Rufus `src/hash.c:PE256Buffer` / U-Boot `efi_image_loader.c`),
//! and `.sbat` section extractor.

use lufus_core::{LufusError, Result};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct PeInfo {
    pub is_pe64: bool,
    pub machine: u16,
    pub pe256: [u8; 32],
    pub sbat_csv: Option<String>,
    pub has_authenticode_sig: bool,
}

/// Parse a PE32/PE32+ EFI binary buffer, compute its Authenticode PE256 SHA-256 digest,
/// and extract any `.sbat` section CSV text.
pub fn inspect_pe(data: &[u8]) -> Result<PeInfo> {
    if data.len() < 0x40 || &data[0..2] != b"MZ" {
        return Err(LufusError::InvalidArgument("not a valid PE/MZ binary".into()));
    }
    let pe_off = read_u32(data, 0x3c)? as usize;
    if pe_off + 24 > data.len() || &data[pe_off..pe_off + 4] != b"PE\0\0" {
        return Err(LufusError::InvalidArgument("missing PE\\0\\0 signature".into()));
    }

    let coff_off = pe_off + 4;
    let machine = read_u16(data, coff_off)?;
    let num_sections = read_u16(data, coff_off + 2)? as usize;
    let opt_size = read_u16(data, coff_off + 16)? as usize;
    let opt_off = coff_off + 20;
    if opt_off + opt_size > data.len() || opt_size < 96 {
        return Err(LufusError::InvalidArgument("truncated PE optional header".into()));
    }

    let opt_magic = read_u16(data, opt_off)?;
    let is_pe64 = match opt_magic {
        0x010b => false, // PE32
        0x020b => true,  // PE32+
        _ => {
            return Err(LufusError::InvalidArgument(format!(
                "unsupported PE optional header magic: 0x{opt_magic:04x}"
            )))
        }
    };

    let size_of_headers = read_u32(data, opt_off + 60)? as usize;
    if size_of_headers > data.len() {
        return Err(LufusError::InvalidArgument("SizeOfHeaders exceeds file size".into()));
    }

    let checksum_off = opt_off + 64;
    let dd_off = if is_pe64 { opt_off + 112 } else { opt_off + 96 };
    let num_rvas = read_u32(data, dd_off - 4)? as usize;
    let sec_dir_off = dd_off + 4 * 8; // IMAGE_DIRECTORY_ENTRY_SECURITY = index 4

    let (cert_table_off, cert_table_size) = if num_rvas > 4 && sec_dir_off + 8 <= data.len() {
        (
            read_u32(data, sec_dir_off)? as usize,
            read_u32(data, sec_dir_off + 4)? as usize,
        )
    } else {
        (0, 0)
    };
    let has_authenticode_sig = cert_table_off > 0 && cert_table_size > 0;

    // Hash PE headers per Microsoft Authenticode spec:
    // 1) [0 .. CheckSum]
    // 2) [CheckSum + 4 .. SecurityDir]
    // 3) [SecurityDir + 8 .. SizeOfHeaders]
    let mut hasher = Sha256::new();
    hasher.update(&data[0..checksum_off]);
    if num_rvas > 4 && sec_dir_off + 8 <= size_of_headers {
        hasher.update(&data[checksum_off + 4..sec_dir_off]);
        hasher.update(&data[sec_dir_off + 8..size_of_headers]);
    } else {
        hasher.update(&data[checksum_off + 4..size_of_headers]);
    }

    // Parse section headers, sort by PointerToRawData, extract `.sbat` if present
    let sec_table_off = opt_off + opt_size;
    let mut sections: Vec<(usize, usize)> = Vec::with_capacity(num_sections);
    let mut sbat_csv = None;

    for i in 0..num_sections {
        let sh = sec_table_off + i * 40;
        if sh + 40 > data.len() {
            break;
        }
        let name_bytes = &data[sh..sh + 8];
        let raw_size = read_u32(data, sh + 16)? as usize;
        let raw_ptr = read_u32(data, sh + 20)? as usize;

        if raw_size > 0 && raw_ptr + raw_size <= data.len() {
            sections.push((raw_ptr, raw_size));
            if name_bytes.starts_with(b".sbat") {
                let s = String::from_utf8_lossy(&data[raw_ptr..raw_ptr + raw_size])
                    .trim_end_matches('\0')
                    .to_string();
                sbat_csv = Some(s);
            }
        }
    }

    sections.sort_by_key(|&(ptr, _)| ptr);

    let mut hashed_end = size_of_headers;
    for (ptr, sz) in sections {
        hasher.update(&data[ptr..ptr + sz]);
        hashed_end = hashed_end.max(ptr + sz);
    }

    // Hash any trailing data after the last section, excluding the Authenticode signature table
    let extra_end = if has_authenticode_sig && cert_table_off <= data.len() {
        data.len().saturating_sub(cert_table_size)
    } else {
        data.len()
    };
    if extra_end > hashed_end {
        hasher.update(&data[hashed_end..extra_end]);
    }

    let mut pe256 = [0u8; 32];
    pe256.copy_from_slice(&hasher.finalize());

    Ok(PeInfo {
        is_pe64,
        machine,
        pe256,
        sbat_csv,
        has_authenticode_sig,
    })
}

fn read_u16(data: &[u8], off: usize) -> Result<u16> {
    let slice = data
        .get(off..off + 2)
        .ok_or_else(|| LufusError::InvalidArgument("unexpected EOF reading u16".into()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Result<u32> {
    let slice = data
        .get(off..off + 4)
        .ok_or_else(|| LufusError::InvalidArgument("unexpected EOF reading u32".into()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lufus_core::assets::find_resources_dir;

    #[test]
    fn inspects_bundled_uefi_md5sum_bootx64_efi() {
        let Some(res) = find_resources_dir() else {
            return;
        };
        let bytes = std::fs::read(res.join("md5/bootx64.efi")).unwrap();
        let info = inspect_pe(&bytes).unwrap();
        assert!(info.is_pe64);
        assert_eq!(info.machine, 0x8664); // AMD64
        assert!(info.has_authenticode_sig);
        assert_ne!(info.pe256, [0u8; 32]);
    }
}
