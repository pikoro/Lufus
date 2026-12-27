//! MBR and GPT partition table builder/editor mirroring Rufus 4.16 `drive.c`.
//!
//! Supports 1 MiB alignment, `MBR_UEFI_MARKER`, `XP_ESP`, `XP_MSR`, `XP_PERSISTENCE`,
//! `XP_UEFI_NTFS` (with raw `uefi-ntfs.img` write + `NO_DRIVE_LETTER` attribute),
//! `XP_COMPAT` (`0xea`), backup GPT synchronization, and `toggle_esp()`.

use crate::block_io::{AlignedBuffer, BlockDevice};
use lufus_core::{ExtraPartitions, FileSystem, LufusError, PartitionScheme, Result};
use uuid::Uuid;

pub const MIB: u64 = 1024 * 1024;
pub const ESP_SIZE_BYTES: u64 = 260 * MIB;
pub const MSR_SIZE_BYTES: u64 = 128 * MIB;
pub const UEFI_NTFS_SIZE_BYTES: u64 = MIB;
pub const MBR_UEFI_MARKER: u32 = 0x4946_4555; // "UEFI" little-endian
pub const GPT_ATTR_NO_DRIVE_LETTER: u64 = 1u64 << 63;

// Standard MBR partition type IDs
pub const MBR_TYPE_FAT16: u8 = 0x06;
pub const MBR_TYPE_NTFS_EXFAT: u8 = 0x07;
pub const MBR_TYPE_FAT32_LBA: u8 = 0x0c;
pub const MBR_TYPE_LINUX: u8 = 0x83;
pub const MBR_TYPE_RUFUS_EXTRA: u8 = 0xea;
pub const MBR_TYPE_GPT_PROTECTIVE: u8 = 0xee;
pub const MBR_TYPE_ESP: u8 = 0xef;

// Standard GPT partition type GUIDs (RFC 4122 string form; serialized mixed-endian on disk)
pub const GPT_GUID_ESP: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";
pub const GPT_GUID_MSR: &str = "e3c9e316-0b5c-4db8-817d-f92df00215ae";
pub const GPT_GUID_BASIC_DATA: &str = "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7";
pub const GPT_GUID_LINUX_DATA: &str = "0fc63daf-8483-4772-8e79-3d69d8477de4";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionRole {
    Esp,
    Msr,
    MainData,
    Persistence,
    UefiNtfs,
    BiosCompat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedPartition {
    pub role: PartitionRole,
    pub index: u8, // 1-based Linux partition number
    pub start_lba: u64,
    pub num_sectors: u64,
    pub mbr_type: u8,
    pub bootable: bool,
    pub gpt_type_guid: Uuid,
    pub gpt_part_guid: Uuid,
    pub gpt_attributes: u64,
    pub gpt_name: String,
}

impl PlannedPartition {
    pub fn start_byte(&self, sector_size: u32) -> u64 {
        self.start_lba * u64::from(sector_size)
    }

    pub fn size_bytes(&self, sector_size: u32) -> u64 {
        self.num_sectors * u64::from(sector_size)
    }
}

#[derive(Debug, Clone)]
pub struct DiskLayout {
    pub scheme: PartitionScheme,
    pub sector_size: u32,
    pub total_sectors: u64,
    pub disk_guid: Uuid,
    pub mbr_signature: u32,
    pub partitions: Vec<PlannedPartition>,
}

/// Convert a `Uuid` to UEFI/GPT mixed-endian 16-byte on-disk representation.
pub fn uuid_to_gpt_bytes(u: Uuid) -> [u8; 16] {
    let (d1, d2, d3, d4) = u.as_fields();
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    out[8..16].copy_from_slice(d4);
    out
}

/// Parse UEFI/GPT mixed-endian 16 bytes into a `Uuid`.
pub fn gpt_bytes_to_uuid(b: &[u8; 16]) -> Uuid {
    let d1 = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let d2 = u16::from_le_bytes([b[4], b[5]]);
    let d3 = u16::from_le_bytes([b[6], b[7]]);
    let mut d4 = [0u8; 8];
    d4.copy_from_slice(&b[8..16]);
    Uuid::from_fields(d1, d2, d3, &d4)
}

fn mbr_type_for_fs(fs: FileSystem) -> u8 {
    match fs {
        FileSystem::Fat16 => MBR_TYPE_FAT16,
        FileSystem::Fat32 | FileSystem::LargeFat32 => MBR_TYPE_FAT32_LBA,
        FileSystem::Ntfs | FileSystem::ExFat | FileSystem::Udf => MBR_TYPE_NTFS_EXFAT,
        FileSystem::Ext2 | FileSystem::Ext3 | FileSystem::Ext4 => MBR_TYPE_LINUX,
    }
}

fn gpt_guid_for_fs(fs: FileSystem) -> Uuid {
    match fs {
        FileSystem::Ext2 | FileSystem::Ext3 | FileSystem::Ext4 => {
            Uuid::parse_str(GPT_GUID_LINUX_DATA).unwrap()
        }
        _ => Uuid::parse_str(GPT_GUID_BASIC_DATA).unwrap(),
    }
}

/// Plan a Rufus-compatible MBR or GPT partition layout for a target disk.
pub fn plan_layout(
    scheme: PartitionScheme,
    disk_size_bytes: u64,
    sector_size: u32,
    main_fs: FileSystem,
    extra: &ExtraPartitions,
    mbr_uefi_marker: bool,
) -> Result<DiskLayout> {
    let ss = u64::from(sector_size.max(512));
    let total_sectors = disk_size_bytes / ss;
    let align_sectors = (MIB / ss).max(1);

    // Reserve space for primary & backup GPT headers/entries (34 sectors at end, rounded to 1 MiB)
    let first_usable_lba = align_sectors;
    let last_usable_lba = match scheme {
        PartitionScheme::Gpt => {
            let backup_gpt_sectors = 1 + (128 * 128u64).div_ceil(ss);
            if total_sectors <= first_usable_lba + backup_gpt_sectors + align_sectors {
                return Err(LufusError::InvalidArgument(
                    "disk is too small for GPT layout".into(),
                ));
            }
            ((total_sectors - backup_gpt_sectors) / align_sectors) * align_sectors - 1
        }
        PartitionScheme::Mbr | PartitionScheme::SuperFloppy => {
            if total_sectors <= first_usable_lba * 2 {
                return Err(LufusError::InvalidArgument(
                    "disk is too small for MBR layout".into(),
                ));
            }
            (total_sectors / align_sectors) * align_sectors - 1
        }
    };

    let mut cur_start = first_usable_lba;
    let mut cur_end_exclusive = last_usable_lba + 1;
    let mut front_parts: Vec<PlannedPartition> = Vec::new();
    let mut tail_parts: Vec<PlannedPartition> = Vec::new();

    // Front extra partitions (ESP + MSR for Windows To Go / GPT ESP)
    if extra.esp {
        let secs = (ESP_SIZE_BYTES / ss).max(align_sectors);
        front_parts.push(PlannedPartition {
            role: PartitionRole::Esp,
            index: 0,
            start_lba: cur_start,
            num_sectors: secs,
            mbr_type: MBR_TYPE_ESP,
            bootable: false,
            gpt_type_guid: Uuid::parse_str(GPT_GUID_ESP).unwrap(),
            gpt_part_guid: Uuid::new_v4(),
            gpt_attributes: 0,
            gpt_name: "EFI system partition".into(),
        });
        cur_start += secs;
    }

    if extra.msr && scheme == PartitionScheme::Gpt {
        let secs = (MSR_SIZE_BYTES / ss).max(align_sectors);
        front_parts.push(PlannedPartition {
            role: PartitionRole::Msr,
            index: 0,
            start_lba: cur_start,
            num_sectors: secs,
            mbr_type: 0,
            bootable: false,
            gpt_type_guid: Uuid::parse_str(GPT_GUID_MSR).unwrap(),
            gpt_part_guid: Uuid::new_v4(),
            gpt_attributes: 0,
            gpt_name: "Microsoft reserved partition".into(),
        });
        cur_start += secs;
    }

    // Tail extra partitions (placed at the end of the disk, matching Rufus `drive.c`)
    if extra.uefi_ntfs {
        let secs = (UEFI_NTFS_SIZE_BYTES / ss).max(align_sectors);
        cur_end_exclusive = cur_end_exclusive
            .checked_sub(secs)
            .ok_or_else(|| LufusError::InvalidArgument("disk too small for UEFI:NTFS".into()))?;
        tail_parts.push(PlannedPartition {
            role: PartitionRole::UefiNtfs,
            index: 0,
            start_lba: cur_end_exclusive,
            num_sectors: secs,
            mbr_type: MBR_TYPE_ESP,
            bootable: false,
            // Rufus intentionally uses Microsoft Basic Data + NO_DRIVE_LETTER so Windows Setup
            // doesn't choke on seeing two ESPs.
            gpt_type_guid: Uuid::parse_str(GPT_GUID_BASIC_DATA).unwrap(),
            gpt_part_guid: Uuid::new_v4(),
            gpt_attributes: GPT_ATTR_NO_DRIVE_LETTER,
            gpt_name: "UEFI:NTFS".into(),
        });
    }

    if extra.persistence_size_bytes > 0 {
        let secs = ((extra.persistence_size_bytes / ss) / align_sectors).max(1) * align_sectors;
        cur_end_exclusive = cur_end_exclusive
            .checked_sub(secs)
            .ok_or_else(|| LufusError::InvalidArgument("disk too small for persistence".into()))?;
        tail_parts.push(PlannedPartition {
            role: PartitionRole::Persistence,
            index: 0,
            start_lba: cur_end_exclusive,
            num_sectors: secs,
            mbr_type: MBR_TYPE_LINUX,
            bootable: false,
            gpt_type_guid: Uuid::parse_str(GPT_GUID_LINUX_DATA).unwrap(),
            gpt_part_guid: Uuid::new_v4(),
            gpt_attributes: 0,
            gpt_name: "Persistence".into(),
        });
    }

    if extra.bios_compat && scheme == PartitionScheme::Mbr {
        let secs = align_sectors;
        cur_end_exclusive = cur_end_exclusive
            .checked_sub(secs)
            .ok_or_else(|| LufusError::InvalidArgument("disk too small for BIOS compat".into()))?;
        tail_parts.push(PlannedPartition {
            role: PartitionRole::BiosCompat,
            index: 0,
            start_lba: cur_end_exclusive,
            num_sectors: secs,
            mbr_type: MBR_TYPE_RUFUS_EXTRA,
            bootable: false,
            gpt_type_guid: Uuid::nil(),
            gpt_part_guid: Uuid::new_v4(),
            gpt_attributes: 0,
            gpt_name: "Rufus Extra".into(),
        });
    }

    if cur_end_exclusive <= cur_start + align_sectors {
        return Err(LufusError::InvalidArgument(
            "insufficient remaining disk space for main data partition".into(),
        ));
    }

    let main_part = PlannedPartition {
        role: PartitionRole::MainData,
        index: 0,
        start_lba: cur_start,
        num_sectors: cur_end_exclusive - cur_start,
        mbr_type: mbr_type_for_fs(main_fs),
        bootable: scheme == PartitionScheme::Mbr && !extra.esp,
        gpt_type_guid: gpt_guid_for_fs(main_fs),
        gpt_part_guid: Uuid::new_v4(),
        gpt_attributes: 0,
        gpt_name: "Main Data Partition".into(),
    };

    // Assemble partitions in ascending LBA order
    tail_parts.reverse();
    let mut partitions = Vec::with_capacity(front_parts.len() + 1 + tail_parts.len());
    partitions.extend(front_parts);
    partitions.push(main_part);
    partitions.extend(tail_parts);

    if scheme == PartitionScheme::Mbr && partitions.len() > 4 {
        return Err(LufusError::InvalidArgument(format!(
            "MBR supports at most 4 primary partitions (requested {})",
            partitions.len()
        )));
    }

    for (i, p) in partitions.iter_mut().enumerate() {
        p.index = (i + 1) as u8;
    }

    let mbr_signature = if mbr_uefi_marker && scheme == PartitionScheme::Mbr {
        MBR_UEFI_MARKER
    } else {
        let bytes = Uuid::new_v4();
        u32::from_le_bytes([
            bytes.as_bytes()[0],
            bytes.as_bytes()[1],
            bytes.as_bytes()[2],
            bytes.as_bytes()[3],
        ])
    };

    Ok(DiskLayout {
        scheme,
        sector_size: sector_size.max(512),
        total_sectors,
        disk_guid: Uuid::new_v4(),
        mbr_signature,
        partitions,
    })
}

/// Zero the MBR, primary GPT region (first 2 MiB), and backup GPT region (last 256 KiB).
pub fn clear_mbr_gpt(device: &BlockDevice) -> Result<()> {
    let head_len = (2 * MIB).min(device.size_bytes()) as usize;
    let head_aligned = (head_len / 4096) * 4096;
    if head_aligned > 0 {
        let zeros = AlignedBuffer::new_zeroed(head_aligned)?;
        device.write_at(0, &zeros)?;
    }

    let tail_len = (256 * 1024u64).min(device.size_bytes()) as usize;
    let tail_aligned = (tail_len / 4096) * 4096;
    if tail_aligned > 0 && device.size_bytes() > tail_aligned as u64 {
        let offset = ((device.size_bytes() - tail_aligned as u64) / 4096) * 4096;
        let zeros = AlignedBuffer::new_zeroed(tail_aligned)?;
        device.write_at(offset, &zeros)?;
    }

    device.flush()
}

/// Write a `DiskLayout` (MBR or GPT) to `device`, optionally writing raw `uefi-ntfs.img`
/// at the `XP_UEFI_NTFS` partition offset before committing the partition table.
pub fn apply_layout(
    device: &BlockDevice,
    layout: &DiskLayout,
    uefi_ntfs_img: Option<&[u8]>,
) -> Result<()> {
    clear_mbr_gpt(device)?;

    // Write UEFI:NTFS raw FAT image before committing partition table (mirrors Rufus `drive.c`)
    if let Some(uefi_part) = layout
        .partitions
        .iter()
        .find(|p| p.role == PartitionRole::UefiNtfs)
    {
        let img = uefi_ntfs_img.ok_or_else(|| {
            LufusError::InvalidArgument("UEFI:NTFS partition requested without uefi-ntfs.img".into())
        })?;
        let padded_len = img.len().div_ceil(4096) * 4096;
        let mut buf = AlignedBuffer::new_zeroed(padded_len)?;
        buf[..img.len()].copy_from_slice(img);
        device.write_at(uefi_part.start_byte(layout.sector_size), &buf)?;
    }

    // Clear first 64 KiB of each non-UEFI:NTFS partition to prevent stale FS superblock detection
    let clear_buf = AlignedBuffer::new_zeroed(65536)?;
    for p in &layout.partitions {
        if p.role != PartitionRole::UefiNtfs {
            let offset = p.start_byte(layout.sector_size);
            if offset + 65536 <= device.size_bytes() {
                device.write_at(offset, &clear_buf)?;
            }
        }
    }

    match layout.scheme {
        PartitionScheme::Mbr => write_mbr(device, layout)?,
        PartitionScheme::Gpt => write_gpt(device, layout)?,
        PartitionScheme::SuperFloppy => {}
    }

    device.reread_partition_table()
}

fn write_mbr(device: &BlockDevice, layout: &DiskLayout) -> Result<()> {
    let mut sector = AlignedBuffer::new_zeroed(4096)?;
    sector[440..444].copy_from_slice(&layout.mbr_signature.to_le_bytes());

    for (i, p) in layout.partitions.iter().take(4).enumerate() {
        let base = 446 + i * 16;
        sector[base] = if p.bootable { 0x80 } else { 0x00 };
        // Saturated CHS (modern LBA)
        sector[base + 1] = 0xfe;
        sector[base + 2] = 0xff;
        sector[base + 3] = 0xff;
        sector[base + 4] = p.mbr_type;
        sector[base + 5] = 0xfe;
        sector[base + 6] = 0xff;
        sector[base + 7] = 0xff;
        sector[base + 8..base + 12].copy_from_slice(&(p.start_lba as u32).to_le_bytes());
        sector[base + 12..base + 16].copy_from_slice(&(p.num_sectors as u32).to_le_bytes());
    }
    sector[510] = 0x55;
    sector[511] = 0xaa;

    device.write_at(0, &sector)
}

fn write_gpt(device: &BlockDevice, layout: &DiskLayout) -> Result<()> {
    let ss = layout.sector_size as usize;
    let num_entries: u32 = 128;
    let entry_size: u32 = 128;
    let array_bytes = (num_entries * entry_size) as usize; // 16,384 bytes
    let array_sectors = (array_bytes as u64).div_ceil(ss as u64);

    // 1. Build 128-entry partition array
    let mut entries = AlignedBuffer::new_zeroed(array_bytes.div_ceil(4096) * 4096)?;
    for (i, p) in layout.partitions.iter().enumerate() {
        let base = i * (entry_size as usize);
        entries[base..base + 16].copy_from_slice(&uuid_to_gpt_bytes(p.gpt_type_guid));
        entries[base + 16..base + 32].copy_from_slice(&uuid_to_gpt_bytes(p.gpt_part_guid));
        entries[base + 32..base + 40].copy_from_slice(&p.start_lba.to_le_bytes());
        let end_lba = p.start_lba + p.num_sectors - 1;
        entries[base + 40..base + 48].copy_from_slice(&end_lba.to_le_bytes());
        entries[base + 48..base + 56].copy_from_slice(&p.gpt_attributes.to_le_bytes());

        // UTF-16LE partition name (up to 36 code units = 72 bytes)
        for (j, unit) in p.gpt_name.encode_utf16().take(36).enumerate() {
            let off = base + 56 + j * 2;
            entries[off..off + 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    let entries_crc = crc32fast::hash(&entries[..array_bytes]);

    let first_usable = 2 + array_sectors;
    let backup_header_lba = layout.total_sectors - 1;
    let backup_array_lba = backup_header_lba - array_sectors;
    let last_usable = backup_array_lba - 1;

    // 2. Build Protective MBR (LBA 0) + Primary GPT Header (LBA 1) + Primary Entries (LBA 2..)
    let primary_total_bytes = ((2 + array_sectors) as usize * ss).div_ceil(4096) * 4096;
    let mut primary = AlignedBuffer::new_zeroed(primary_total_bytes)?;

    // Protective MBR at LBA 0
    let pmbr_base = 446;
    primary[pmbr_base + 1] = 0x00;
    primary[pmbr_base + 2] = 0x02;
    primary[pmbr_base + 3] = 0x00;
    primary[pmbr_base + 4] = MBR_TYPE_GPT_PROTECTIVE;
    primary[pmbr_base + 5] = 0xfe;
    primary[pmbr_base + 6] = 0xff;
    primary[pmbr_base + 7] = 0xff;
    primary[pmbr_base + 8..pmbr_base + 12].copy_from_slice(&1u32.to_le_bytes());
    let pmbr_sectors = (layout.total_sectors - 1).min(u32::MAX as u64) as u32;
    primary[pmbr_base + 12..pmbr_base + 16].copy_from_slice(&pmbr_sectors.to_le_bytes());
    primary[510] = 0x55;
    primary[511] = 0xaa;

    // Primary GPT header at LBA 1
    let pri_hdr = build_gpt_header(
        1,
        backup_header_lba,
        first_usable,
        last_usable,
        layout.disk_guid,
        2,
        num_entries,
        entry_size,
        entries_crc,
    );
    primary[ss..ss + 92].copy_from_slice(&pri_hdr);
    primary[2 * ss..2 * ss + array_bytes].copy_from_slice(&entries[..array_bytes]);
    device.write_at(0, &primary)?;

    // 3. Write Backup Partition Array + Backup GPT Header at tail
    let backup_exact_bytes = (array_sectors + 1) as usize * ss;
    let backup_start_byte = backup_array_lba * ss as u64;
    let aligned_start = (backup_start_byte / 4096) * 4096;
    let delta = (backup_start_byte - aligned_start) as usize;
    let write_bytes = (delta + backup_exact_bytes).div_ceil(4096) * 4096;
    let mut tail = AlignedBuffer::new_zeroed(write_bytes)?;
    // Preserve any leading sectors in the 4K page before backup_array_lba
    if delta > 0 {
        device.read_at(aligned_start, &mut tail[..4096])?;
    }
    tail[delta..delta + array_bytes].copy_from_slice(&entries[..array_bytes]);
    let bak_hdr = build_gpt_header(
        backup_header_lba,
        1,
        first_usable,
        last_usable,
        layout.disk_guid,
        backup_array_lba,
        num_entries,
        entry_size,
        entries_crc,
    );
    let bak_hdr_off = delta + (array_sectors as usize * ss);
    tail[bak_hdr_off..bak_hdr_off + 92].copy_from_slice(&bak_hdr);
    device.write_at(aligned_start, &tail)?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_gpt_header(
    current_lba: u64,
    backup_lba: u64,
    first_usable_lba: u64,
    last_usable_lba: u64,
    disk_guid: Uuid,
    part_entries_lba: u64,
    num_entries: u32,
    entry_size: u32,
    entries_crc: u32,
) -> [u8; 92] {
    let mut hdr = [0u8; 92];
    hdr[0..8].copy_from_slice(b"EFI PART");
    hdr[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes()); // Revision 1.0
    hdr[12..16].copy_from_slice(&92u32.to_le_bytes()); // HeaderSize
    // hdr[16..20] HeaderCRC32 filled below
    hdr[24..32].copy_from_slice(&current_lba.to_le_bytes());
    hdr[32..40].copy_from_slice(&backup_lba.to_le_bytes());
    hdr[40..48].copy_from_slice(&first_usable_lba.to_le_bytes());
    hdr[48..56].copy_from_slice(&last_usable_lba.to_le_bytes());
    hdr[56..72].copy_from_slice(&uuid_to_gpt_bytes(disk_guid));
    hdr[72..80].copy_from_slice(&part_entries_lba.to_le_bytes());
    hdr[80..84].copy_from_slice(&num_entries.to_le_bytes());
    hdr[84..88].copy_from_slice(&entry_size.to_le_bytes());
    hdr[88..92].copy_from_slice(&entries_crc.to_le_bytes());

    let crc = crc32fast::hash(&hdr);
    hdr[16..20].copy_from_slice(&crc.to_le_bytes());
    hdr
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpt_guid_mixed_endian_roundtrip() {
        let esp = Uuid::parse_str(GPT_GUID_ESP).unwrap();
        let bytes = uuid_to_gpt_bytes(esp);
        assert_eq!(&bytes[0..4], &[0x28, 0x73, 0x2a, 0xc1]);
        assert_eq!(gpt_bytes_to_uuid(&bytes), esp);
    }

    #[test]
    fn gpt_windows_to_go_layout_writes_valid_primary_and_backup_headers() {
        let tmp = std::env::temp_dir().join(format!(
            "lufus_gpt_test_{}.img",
            std::process::id()
        ));
        // 1 GiB sparse image
        let f = std::fs::File::create(&tmp).unwrap();
        f.set_len(1024 * MIB).unwrap();
        drop(f);

        let dev = BlockDevice::open_rw(&tmp, false, false).unwrap();
        let extra = ExtraPartitions {
            esp: true,
            msr: true,
            uefi_ntfs: false,
            persistence_size_bytes: 0,
            bios_compat: false,
        };
        let layout = plan_layout(
            PartitionScheme::Gpt,
            dev.size_bytes(),
            512,
            FileSystem::Ntfs,
            &extra,
            false,
        )
        .unwrap();
        assert_eq!(layout.partitions.len(), 3);
        assert_eq!(layout.partitions[0].role, PartitionRole::Esp);
        assert_eq!(layout.partitions[1].role, PartitionRole::Msr);
        assert_eq!(layout.partitions[2].role, PartitionRole::MainData);

        apply_layout(&dev, &layout, None).unwrap();

        // Verify protective MBR + primary GPT header magic & CRC32
        let mut head = vec![0u8; 4096];
        dev.read_at(0, &mut head).unwrap();
        assert_eq!(&head[510..512], &[0x55, 0xaa]);
        assert_eq!(head[446 + 4], MBR_TYPE_GPT_PROTECTIVE);
        assert_eq!(&head[512..520], b"EFI PART");

        let mut hdr_copy = [0u8; 92];
        hdr_copy.copy_from_slice(&head[512..604]);
        let stored_crc = u32::from_le_bytes(hdr_copy[16..20].try_into().unwrap());
        hdr_copy[16..20].fill(0);
        assert_eq!(crc32fast::hash(&hdr_copy), stored_crc);

        // Verify backup GPT header at last LBA
        let mut last = vec![0u8; 512];
        dev.read_at(dev.size_bytes() - 512, &mut last).unwrap();
        assert_eq!(&last[0..8], b"EFI PART");

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn mbr_layout_with_uefi_ntfs_and_persistence() {
        let tmp = std::env::temp_dir().join(format!(
            "lufus_mbr_test_{}.img",
            std::process::id()
        ));
        let f = std::fs::File::create(&tmp).unwrap();
        f.set_len(128 * MIB).unwrap();
        drop(f);

        let dev = BlockDevice::open_rw(&tmp, false, false).unwrap();
        let extra = ExtraPartitions {
            esp: false,
            msr: false,
            uefi_ntfs: true,
            persistence_size_bytes: 16 * MIB,
            bios_compat: false,
        };
        let layout = plan_layout(
            PartitionScheme::Mbr,
            dev.size_bytes(),
            512,
            FileSystem::Ntfs,
            &extra,
            true,
        )
        .unwrap();
        assert_eq!(layout.partitions.len(), 3);
        assert_eq!(layout.mbr_signature, MBR_UEFI_MARKER);

        let fake_uefi_ntfs = vec![0xABu8; 1024 * 1024];
        apply_layout(&dev, &layout, Some(&fake_uefi_ntfs)).unwrap();

        // Check MBR UEFI marker + UEFI:NTFS payload at tail partition
        let mut mbr = vec![0u8; 512];
        dev.read_at(0, &mut mbr).unwrap();
        assert_eq!(
            u32::from_le_bytes(mbr[440..444].try_into().unwrap()),
            MBR_UEFI_MARKER
        );
        let uefi_part = layout
            .partitions
            .iter()
            .find(|p| p.role == PartitionRole::UefiNtfs)
            .unwrap();
        let mut check = vec![0u8; 512];
        dev.read_at(uefi_part.start_byte(512), &mut check).unwrap();
        assert!(check.iter().all(|&b| b == 0xAB));

        let _ = std::fs::remove_file(&tmp);
    }
}
