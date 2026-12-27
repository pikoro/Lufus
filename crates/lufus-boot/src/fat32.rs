//! Pure-Rust Large FAT32 formatter ported from Rufus 4.16 `format_fat32.c` (Ridgecrop fat32format).
//!
//! Formats FAT32 partitions up to 2 TiB with 1 MiB data-region alignment, primary & backup
//! boot/FSInfo sectors (sectors 0 & 6), and volume label root directory entry.

use lufus_core::{LufusError, Result};
use lufus_disk::{AlignedBuffer, BlockDevice};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_FAT32_CLUSTERS: u32 = 0x0fff_fff0;
const MIN_FAT32_CLUSTERS: u32 = 65_526;

#[derive(Debug, Clone)]
pub struct Fat32FormatOptions {
    pub partition_offset_bytes: u64,
    pub partition_size_bytes: u64,
    pub sector_size: u32,
    pub sectors_per_cluster: Option<u32>,
    pub volume_label: String,
    pub hidden_sectors: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fat32Geometry {
    pub bytes_per_sector: u32,
    pub sectors_per_cluster: u32,
    pub reserved_sectors: u16,
    pub fat_size_sectors: u32,
    pub total_sectors: u32,
    pub total_clusters: u32,
    pub data_start_sector: u32,
}

/// Choose default cluster size per Microsoft FAT32 specification (matching `format_fat32.c`).
pub fn default_sectors_per_cluster(partition_size_bytes: u64, sector_size: u32) -> u32 {
    let mb = partition_size_bytes / (1024 * 1024);
    let cluster_bytes: u32 = if mb <= 260 {
        512
    } else if mb <= 8 * 1024 {
        4096
    } else if mb <= 16 * 1024 {
        8192
    } else if mb <= 32 * 1024 {
        16384
    } else {
        32768
    };
    (cluster_bytes / sector_size.max(512)).clamp(1, 128)
}

/// Compute 1 MiB-aligned FAT32 BPB geometry.
pub fn compute_fat32_geometry(opts: &Fat32FormatOptions) -> Result<Fat32Geometry> {
    let bps = opts.sector_size.max(512);
    if !bps.is_power_of_two() || bps > 4096 {
        return Err(LufusError::InvalidArgument(format!(
            "unsupported FAT32 sector size: {bps}"
        )));
    }
    let total_sectors_u64 = opts.partition_size_bytes / u64::from(bps);
    if total_sectors_u64 > u64::from(u32::MAX) {
        return Err(LufusError::InvalidArgument(
            "partition exceeds FAT32 32-bit sector limit (2 TiB at 512B sectors)".into(),
        ));
    }
    let total_sectors = total_sectors_u64 as u32;
    let spc = opts
        .sectors_per_cluster
        .unwrap_or_else(|| default_sectors_per_cluster(opts.partition_size_bytes, bps));
    if !spc.is_power_of_two() || spc == 0 || spc > 128 {
        return Err(LufusError::InvalidArgument(format!(
            "invalid sectors_per_cluster: {spc}"
        )));
    }

    let mut reserved_sectors: u32 = 32;
    let num_fats: u32 = 2;

    // Iteratively solve for fat_size and 1 MiB alignment (mirrors `format_fat32.c`)
    let align_sectors = (1024 * 1024u32 / bps).max(1);
    let mut fat_size = compute_fat_size(total_sectors, reserved_sectors, spc, num_fats, bps);

    let system_area = reserved_sectors + num_fats * fat_size;
    let rem = system_area % align_sectors;
    if rem != 0 {
        reserved_sectors += align_sectors - rem;
        fat_size = compute_fat_size(total_sectors, reserved_sectors, spc, num_fats, bps);
    }

    if reserved_sectors > u32::from(u16::MAX) {
        reserved_sectors = 32;
        fat_size = compute_fat_size(total_sectors, reserved_sectors, spc, num_fats, bps);
    }

    let data_start_sector = reserved_sectors + num_fats * fat_size;
    if total_sectors <= data_start_sector {
        return Err(LufusError::InvalidArgument(
            "partition too small for FAT32".into(),
        ));
    }
    let data_sectors = total_sectors - data_start_sector;
    let total_clusters = data_sectors / spc;

    if total_clusters < MIN_FAT32_CLUSTERS {
        return Err(LufusError::InvalidArgument(format!(
            "too few clusters ({total_clusters}) for FAT32 (min {MIN_FAT32_CLUSTERS})"
        )));
    }
    if total_clusters > MAX_FAT32_CLUSTERS {
        return Err(LufusError::InvalidArgument(format!(
            "too many clusters ({total_clusters}) for FAT32 (max {MAX_FAT32_CLUSTERS})"
        )));
    }

    Ok(Fat32Geometry {
        bytes_per_sector: bps,
        sectors_per_cluster: spc,
        reserved_sectors: reserved_sectors as u16,
        fat_size_sectors: fat_size,
        total_sectors,
        total_clusters,
        data_start_sector,
    })
}

fn compute_fat_size(
    total_sectors: u32,
    reserved_sectors: u32,
    spc: u32,
    num_fats: u32,
    bps: u32,
) -> u32 {
    let tmp1 = u64::from(total_sectors.saturating_sub(reserved_sectors));
    let tmp2 = (256u64 * u64::from(spc) + u64::from(num_fats)) / 2;
    let bytes_div = u64::from(bps) / 512;
    let denom = (tmp2 * bytes_div).max(1);
    ((tmp1 + denom - 1) / denom) as u32
}

fn format_fat_label(label: &str) -> [u8; 11] {
    let mut out = [b' '; 11];
    let clean: String = label
        .chars()
        .filter(|c| c.is_ascii() && !matches!(c, '"' | '*' | '+' | ',' | '.' | '/' | ':' | ';' | '<' | '=' | '>' | '?' | '[' | '\\' | ']' | '|'))
        .map(|c| c.to_ascii_uppercase())
        .take(11)
        .collect();
    if clean.is_empty() {
        out.copy_from_slice(b"NO NAME    ");
    } else {
        out[..clean.len()].copy_from_slice(clean.as_bytes());
    }
    out
}

/// Format a partition slice on `device` as FAT32 (bypassing any 32 GiB limit).
pub fn format_large_fat32(device: &BlockDevice, opts: &Fat32FormatOptions) -> Result<Fat32Geometry> {
    let geo = compute_fat32_geometry(opts)?;
    let bps = geo.bytes_per_sector as usize;
    let label = format_fat_label(&opts.volume_label);

    let vol_id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_secs() ^ d.subsec_nanos() as u64) as u32)
        .unwrap_or(0x1234_5678);

    // 1. Zero reserved + both FATs + root cluster (cluster 2)
    let clear_sectors =
        u64::from(geo.data_start_sector) + u64::from(geo.sectors_per_cluster);
    let clear_bytes = clear_sectors * bps as u64;
    let chunk = 65536usize;
    let zeros = AlignedBuffer::new_zeroed(chunk)?;
    let mut pos: u64 = 0;
    while pos < clear_bytes {
        let rem = (clear_bytes - pos) as usize;
        let len = (rem.min(chunk)).div_ceil(4096) * 4096;
        let write_len = len.min(chunk);
        device.write_at(opts.partition_offset_bytes + pos, &zeros[..write_len])?;
        pos += write_len as u64;
    }

    // 2. Build primary + backup Boot Sector (sector 0 & 6) and FSInfo (sector 1 & 7)
    let mut boot_area = AlignedBuffer::new_zeroed((12 * bps).div_ceil(4096) * 4096)?;

    // Boot sector (sector 0)
    let bs = &mut boot_area[0..bps];
    bs[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]); // JMP short + NOP
    bs[3..11].copy_from_slice(b"MSWIN4.1");
    bs[11..13].copy_from_slice(&(geo.bytes_per_sector as u16).to_le_bytes());
    bs[13] = geo.sectors_per_cluster as u8;
    bs[14..16].copy_from_slice(&geo.reserved_sectors.to_le_bytes());
    bs[16] = 2; // NumFATs
    bs[21] = 0xf8; // Media: fixed/hard disk
    bs[24..26].copy_from_slice(&63u16.to_le_bytes()); // SectorsPerTrack
    bs[26..28].copy_from_slice(&255u16.to_le_bytes()); // NumHeads
    bs[28..32].copy_from_slice(&opts.hidden_sectors.to_le_bytes());
    bs[32..36].copy_from_slice(&geo.total_sectors.to_le_bytes());
    bs[36..40].copy_from_slice(&geo.fat_size_sectors.to_le_bytes());
    bs[44..48].copy_from_slice(&2u32.to_le_bytes()); // RootCluster = 2
    bs[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo = sector 1
    bs[50..52].copy_from_slice(&6u16.to_le_bytes()); // BackupBootSector = sector 6
    bs[64] = 0x80; // DriveNumber
    bs[66] = 0x29; // ExtendedBootSig
    bs[67..71].copy_from_slice(&vol_id.to_le_bytes());
    bs[71..82].copy_from_slice(&label);
    bs[82..90].copy_from_slice(b"FAT32   ");
    bs[510] = 0x55;
    bs[511] = 0xaa;
    if bps > 512 {
        bs[bps - 2] = 0x55;
        bs[bps - 1] = 0xaa;
    }

    // FSInfo (sector 1)
    let fsi = &mut boot_area[bps..2 * bps];
    fsi[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes()); // LeadSig "RRaA"
    fsi[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes()); // StrucSig "rrAa"
    let free_clusters = geo.total_clusters.saturating_sub(1);
    fsi[488..492].copy_from_slice(&free_clusters.to_le_bytes());
    fsi[492..496].copy_from_slice(&3u32.to_le_bytes()); // NextFree = cluster 3
    fsi[510] = 0x55;
    fsi[511] = 0xaa;
    if bps > 512 {
        fsi[bps - 2] = 0x55;
        fsi[bps - 1] = 0xaa;
    }

    // Copy sector 0 -> sector 6, sector 1 -> sector 7 (backup boot & FSInfo)
    let (primary, backup) = boot_area.split_at_mut(6 * bps);
    backup[0..2 * bps].copy_from_slice(&primary[0..2 * bps]);

    device.write_at(opts.partition_offset_bytes, &boot_area)?;

    // 3. Write first sector of FAT1 and FAT2 (clusters 0, 1, and root cluster 2 EOC)
    let mut fat_sec = AlignedBuffer::new_zeroed(4096)?;
    fat_sec[0..4].copy_from_slice(&0x0fff_fff8u32.to_le_bytes());
    fat_sec[4..8].copy_from_slice(&0x0fff_ffffu32.to_le_bytes());
    fat_sec[8..12].copy_from_slice(&0x0fff_ffffu32.to_le_bytes());

    let fat1_off = opts.partition_offset_bytes + u64::from(geo.reserved_sectors) * bps as u64;
    let fat2_off = fat1_off + u64::from(geo.fat_size_sectors) * bps as u64;
    device.write_at(fat1_off, &fat_sec)?;
    device.write_at(fat2_off, &fat_sec)?;

    // 4. Write Volume Label entry in root directory (cluster 2)
    if !opts.volume_label.trim().is_empty() {
        let mut root_sec = AlignedBuffer::new_zeroed(4096)?;
        root_sec[0..11].copy_from_slice(&label);
        root_sec[11] = 0x08; // ATTR_VOLUME_ID
        let root_off = opts.partition_offset_bytes + u64::from(geo.data_start_sector) * bps as u64;
        device.write_at(root_off, &root_sec)?;
    }

    device.flush()?;
    Ok(geo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_valid_fat32_on_sparse_image() {
        let tmp = std::env::temp_dir().join(format!(
            "lufus_fat32_test_{}.img",
            std::process::id()
        ));
        // 64 MiB partition (with 512B clusters -> ~130,000 clusters >= 65,526)
        let size = 64 * 1024 * 1024u64;
        let f = std::fs::File::create(&tmp).unwrap();
        f.set_len(size).unwrap();
        drop(f);

        let dev = BlockDevice::open_rw(&tmp, false, false).unwrap();
        let opts = Fat32FormatOptions {
            partition_offset_bytes: 0,
            partition_size_bytes: size,
            sector_size: 512,
            sectors_per_cluster: Some(1),
            volume_label: "LUFUS_TEST".into(),
            hidden_sectors: 2048,
        };
        let geo = format_large_fat32(&dev, &opts).unwrap();
        assert!(geo.total_clusters >= MIN_FAT32_CLUSTERS);

        // Verify primary & backup boot signatures and FAT32 magic
        let mut head = vec![0u8; 4096];
        dev.read_at(0, &mut head).unwrap();
        assert_eq!(&head[82..90], b"FAT32   ");
        assert_eq!(&head[510..512], &[0x55, 0xaa]);
        assert_eq!(&head[512..516], b"RRaA"); // FSInfo LeadSig
        assert_eq!(&head[6 * 512 + 82..6 * 512 + 90], b"FAT32   "); // Backup boot sector

        let _ = std::fs::remove_file(&tmp);
    }
}
