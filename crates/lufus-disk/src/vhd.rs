//! Fixed VHD footer generation/validation (100% DD-compatible raw image + 512B `"conectix"` footer)
//! and `qemu-img` wrapper for dynamic VHD/VHDX conversion.

use crate::block_io::{AlignedBuffer, BlockDevice};
use lufus_core::{LufusError, Result};
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const VHD_COOKIE: &[u8; 8] = b"conectix";
const VHD_DISK_TYPE_FIXED: u32 = 2;
/// Seconds between 1970-01-01 and Microsoft VHD epoch 2000-01-01T00:00:00Z.
const VHD_EPOCH_OFFSET: u64 = 946_684_800;

/// Check if a 512-byte buffer is a valid Microsoft Fixed VHD footer.
pub fn is_fixed_vhd_footer(footer: &[u8; 512]) -> bool {
    if &footer[0..8] != VHD_COOKIE {
        return false;
    }
    let disk_type = u32::from_be_bytes([footer[60], footer[61], footer[62], footer[63]]);
    if disk_type != VHD_DISK_TYPE_FIXED {
        return false;
    }
    let stored_sum = u32::from_be_bytes([footer[64], footer[65], footer[66], footer[67]]);
    compute_vhd_checksum(footer) == stored_sum
}

/// Build a valid 512-byte Microsoft Fixed VHD footer for a raw image of `size_bytes`.
pub fn build_fixed_vhd_footer(size_bytes: u64) -> [u8; 512] {
    let mut f = [0u8; 512];
    f[0..8].copy_from_slice(VHD_COOKIE);
    f[8..12].copy_from_slice(&0x0000_0002u32.to_be_bytes()); // Features: Reserved
    f[12..16].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // File Format Version 1.0
    f[16..24].copy_from_slice(&u64::MAX.to_be_bytes()); // Data Offset (Fixed = 0xFFFFFFFFFFFFFFFF)

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().saturating_sub(VHD_EPOCH_OFFSET) as u32)
        .unwrap_or(0);
    f[24..28].copy_from_slice(&now.to_be_bytes());
    f[28..32].copy_from_slice(b"lufu"); // Creator Application
    f[32..36].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // Creator Version
    f[36..40].copy_from_slice(b"lnx "); // Creator Host OS
    f[40..48].copy_from_slice(&size_bytes.to_be_bytes()); // Original Size
    f[48..56].copy_from_slice(&size_bytes.to_be_bytes()); // Current Size

    let (cyls, heads, spt) = calculate_vhd_chs(size_bytes / 512);
    f[56..58].copy_from_slice(&cyls.to_be_bytes());
    f[58] = heads;
    f[59] = spt;
    f[60..64].copy_from_slice(&VHD_DISK_TYPE_FIXED.to_be_bytes());
    // Checksum at [64..68] filled below
    f[68..84].copy_from_slice(Uuid::new_v4().as_bytes());

    let checksum = compute_vhd_checksum(&f);
    f[64..68].copy_from_slice(&checksum.to_be_bytes());
    f
}

fn compute_vhd_checksum(footer: &[u8; 512]) -> u32 {
    let mut sum: u32 = 0;
    for (i, &b) in footer.iter().enumerate() {
        if (64..68).contains(&i) {
            continue;
        }
        sum = sum.wrapping_add(u32::from(b));
    }
    !sum
}

/// Microsoft VHD Specification Appendix A CHS geometry formula.
fn calculate_vhd_chs(total_sectors: u64) -> (u16, u8, u8) {
    let sectors = total_sectors.min(65535 * 16 * 255);
    let (sectors_per_track, heads, cylinder_times_heads) = if sectors >= 65535 * 16 * 63 {
        let spt = 255u64;
        let h = 16u64;
        (spt, h, sectors / spt)
    } else {
        let spt = 17u64;
        let cth = sectors / spt;
        let mut h = cth.div_ceil(1024);
        if h < 4 {
            h = 4;
        }
        if cth >= h * 1024 || h > 16 {
            let spt2 = 31u64;
            let h2 = 16u64;
            let cth2 = sectors / spt2;
            if cth2 >= h2 * 1024 {
                (63u64, 16u64, sectors / 63)
            } else {
                (spt2, h2, cth2)
            }
        } else {
            (spt, h, cth)
        }
    };
    let cyls = (cylinder_times_heads / heads).min(u16::MAX as u64) as u16;
    (cyls, heads as u8, sectors_per_track as u8)
}

/// Clone a block device to a Fixed `.vhd` file (raw sectors + 512-byte VHD footer).
pub fn save_device_to_fixed_vhd<F>(
    device: &BlockDevice,
    out_path: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<u64>
where
    F: FnMut(u64, u64),
{
    let total = device.size_bytes();
    let chunk_size = (4 * 1024 * 1024usize).min((total as usize / 4096).max(1) * 4096);
    let mut buf = AlignedBuffer::new_zeroed(chunk_size)?;
    let mut out = File::create(out_path)?;

    let mut offset: u64 = 0;
    while offset < total {
        if cancel.load(Ordering::Relaxed) {
            return Err(LufusError::Cancelled);
        }
        let rem = (total - offset) as usize;
        let len = rem.min(chunk_size);
        let n = device.read_at(offset, &mut buf[..len])?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        offset += n as u64;
        on_progress(offset, total);
    }

    let footer = build_fixed_vhd_footer(offset);
    out.write_all(&footer)?;
    out.sync_all()?;
    Ok(offset + 512)
}

/// Convert a raw/VHD/VHDX image using system `qemu-img` (`vpc` for VHD, `vhdx` for VHDX, `raw` for raw).
pub fn convert_with_qemu_img(src: &Path, dst: &Path, out_format: &str) -> Result<()> {
    let output = Command::new("qemu-img")
        .arg("convert")
        .arg("-O")
        .arg(out_format)
        .arg(src)
        .arg(dst)
        .output()?;

    if !output.status.success() {
        return Err(LufusError::ExternalTool {
            tool: "qemu-img".into(),
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_vhd_footer_validates() {
        let footer = build_fixed_vhd_footer(64 * 1024 * 1024);
        assert!(is_fixed_vhd_footer(&footer));
        let mut bad = footer;
        bad[10] ^= 0x01;
        assert!(!is_fixed_vhd_footer(&bad));
    }
}
