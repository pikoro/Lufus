//! MBR, SBR (Secondary Boot Record), and PBR (Partition Boot Record) writers
//! mirroring Rufus 4.16 `format.c` (`WriteMBR`/`WriteSBR`/`WritePBR`) and `ms-sys`.

use lufus_core::{LufusError, Result};
use lufus_disk::{AlignedBuffer, BlockDevice};
use std::fs;
use std::path::Path;

/// Patch MBR bootstrap code (bytes `0..440`) while preserving disk signature (`440..444`)
/// and partition table (`446..510`), ensuring `0x55AA` signature at `510..512`.
pub fn write_mbr_bootstrap(device: &BlockDevice, boot_code: &[u8]) -> Result<()> {
    if boot_code.len() < 440 {
        return Err(LufusError::InvalidArgument(format!(
            "MBR boot code too short ({} bytes, need >= 440)",
            boot_code.len()
        )));
    }
    let mut page = AlignedBuffer::new_zeroed(4096)?;
    device.read_at(0, &mut page)?;
    page[0..440].copy_from_slice(&boot_code[0..440]);
    page[510] = 0x55;
    page[511] = 0xaa;
    device.write_at(0, &page)?;
    device.flush()
}

/// Install GRUB 2 (`resources/grub2/boot.img` + `core.img`) into the MBR + post-MBR gap (LBA 1..).
pub fn write_grub2(device: &BlockDevice, resources_dir: &Path) -> Result<()> {
    let boot_img = fs::read(resources_dir.join("grub2/boot.img"))?;
    let core_img = fs::read(resources_dir.join("grub2/core.img"))?;
    if boot_img.len() < 512 {
        return Err(LufusError::InvalidArgument(
            "grub2/boot.img must be at least 512 bytes".into(),
        ));
    }

    // Total bytes from LBA 0 covering boot.img (512B) + core.img at LBA 1 (offset 512)
    let total_len = (512 + core_img.len()).div_ceil(4096) * 4096;
    let mut buf = AlignedBuffer::new_zeroed(total_len)?;
    device.read_at(0, &mut buf[..4096])?;

    // Copy boot.img bootstrap code, preserving partition table [440..510]
    buf[0..440].copy_from_slice(&boot_img[0..440]);
    // Patch GRUB2 `boot_drive` (0x64 = 0xFF keep BIOS drive) and `kernel_sector` (0x5c = LBA 1)
    buf[0x5c..0x64].copy_from_slice(&1u64.to_le_bytes());
    buf[510] = 0x55;
    buf[511] = 0xaa;

    // Place core.img immediately at LBA 1 (byte offset 512)
    buf[512..512 + core_img.len()].copy_from_slice(&core_img);
    device.write_at(0, &buf)?;
    device.flush()
}

/// Install GRUB4DOS (`resources/grub/grldr.mbr`) into MBR + post-MBR gap while preserving
/// the MBR disk signature and partition table.
pub fn write_grub4dos(device: &BlockDevice, resources_dir: &Path) -> Result<()> {
    let grldr = fs::read(resources_dir.join("grub/grldr.mbr"))?;
    if grldr.len() < 512 {
        return Err(LufusError::InvalidArgument(
            "grub/grldr.mbr must be at least 512 bytes".into(),
        ));
    }

    let total_len = grldr.len().div_ceil(4096) * 4096;
    let mut buf = AlignedBuffer::new_zeroed(total_len)?;
    device.read_at(0, &mut buf[..4096])?;

    // Preserve partition table & disk signature at [440..510]
    let mut saved_pt = [0u8; 70];
    saved_pt.copy_from_slice(&buf[440..510]);

    buf[..grldr.len()].copy_from_slice(&grldr);
    buf[440..510].copy_from_slice(&saved_pt);
    buf[510] = 0x55;
    buf[511] = 0xaa;

    device.write_at(0, &buf)?;
    device.flush()
}

/// Write Rufus's GPT protective BIOS notice MBR (`resources/mbr/msg.bin`) and optional
/// notice text (`resources/mbr/msg.txt` at LBA 34 / 17 KiB, mirroring `format.c:WriteSBR`).
pub fn write_gpt_bios_notice(device: &BlockDevice, resources_dir: &Path) -> Result<()> {
    let msg_bin = fs::read(resources_dir.join("mbr/msg.bin"))?;
    write_mbr_bootstrap(device, &msg_bin)?;

    let msg_txt_path = resources_dir.join("mbr/msg.txt");
    if msg_txt_path.is_file() {
        let msg_txt = fs::read(msg_txt_path)?;
        // Written at LBA 34 (17,408 bytes), aligned inside a 4K-aligned RMW window starting at 16 KiB
        let page_start = 16 * 1024u64;
        let offset_in_page = (34 * 512) - page_start as usize; // 1024 bytes
        let write_len = (offset_in_page + msg_txt.len() + 1).div_ceil(4096) * 4096;
        let mut buf = AlignedBuffer::new_zeroed(write_len)?;
        device.read_at(page_start, &mut buf)?;
        buf[offset_in_page..offset_in_page + msg_txt.len()].copy_from_slice(&msg_txt);
        buf[offset_in_page + msg_txt.len()] = 0;
        device.write_at(page_start, &buf)?;
        device.flush()?;
    }
    Ok(())
}

/// Patch a FAT32 Partition Boot Record (sector 0 + backup sector 6) while preserving the
/// existing FAT32 BPB (`bytes 3..90`).
pub fn patch_fat32_pbr(
    device: &BlockDevice,
    partition_offset_bytes: u64,
    pbr_template_512: &[u8],
) -> Result<()> {
    if pbr_template_512.len() < 512 {
        return Err(LufusError::InvalidArgument(
            "FAT32 PBR template must be at least 512 bytes".into(),
        ));
    }

    let mut page = AlignedBuffer::new_zeroed(4096)?;
    device.read_at(partition_offset_bytes, &mut page)?;

    // Preserve BPB at [3..90]
    let mut bpb = [0u8; 87];
    bpb.copy_from_slice(&page[3..90]);

    // Patch primary boot sector (sector 0)
    page[0..512].copy_from_slice(&pbr_template_512[0..512]);
    page[3..90].copy_from_slice(&bpb);
    page[510] = 0x55;
    page[511] = 0xaa;

    // Mirror to backup boot sector (sector 6 = offset 3072 inside the same 4 KiB page)
    let mut primary_copy = [0u8; 512];
    primary_copy.copy_from_slice(&page[0..512]);
    page[6 * 512..7 * 512].copy_from_slice(&primary_copy);

    device.write_at(partition_offset_bytes, &page)?;
    device.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lufus_core::assets::find_resources_dir;

    #[test]
    fn grub2_write_preserves_mbr_partition_table() {
        let Some(res) = find_resources_dir() else {
            return;
        };
        let tmp = std::env::temp_dir().join(format!(
            "lufus_grub2_test_{}.img",
            std::process::id()
        ));
        let mut initial = vec![0u8; 128 * 1024];
        // Plant sentinel disk signature + partition entry bytes at [440..510]
        initial[440..444].copy_from_slice(&0xdead_beefu32.to_le_bytes());
        initial[446] = 0x80;
        initial[450] = 0x0c;
        std::fs::write(&tmp, &initial).unwrap();

        let dev = BlockDevice::open_rw(&tmp, false, false).unwrap();
        write_grub2(&dev, &res).unwrap();

        let mut verify = vec![0u8; 4096];
        dev.read_at(0, &mut verify).unwrap();
        assert_eq!(&verify[440..444], &0xdead_beefu32.to_le_bytes());
        assert_eq!(verify[446], 0x80);
        assert_eq!(verify[450], 0x0c);
        assert_eq!(&verify[510..512], &[0x55, 0xaa]);
        assert_eq!(
            u64::from_le_bytes(verify[0x5c..0x64].try_into().unwrap()),
            1
        );

        let _ = std::fs::remove_file(&tmp);
    }
}
