//! Bad blocks & fake flash capacity detector ported from Rufus 4.16 `badblocks.c`.
//!
//! Supports all 5 NAND pattern modes (1-pass, 2-pass, 4-pass SLC/MLC/TLC) and
//! `detect_fakes` (stamps each block's 64-bit index at a deterministic intra-block offset
//! on pass 0 to catch capacity-spoofed USB flash drives wrapping around).

use crate::block_io::{AlignedBuffer, BlockDevice};
use lufus_core::{BadBlocksMode, LufusError, Result};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

pub const DEFAULT_BLOCK_SIZE: usize = 512 * 1024; // 512 KiB (matches Rufus `BADBLOCK_BLOCK_SIZE`)
pub const BAD_BLOCKS_THRESHOLD: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BadBlocksReport {
    pub passes_completed: usize,
    pub blocks_tested: u64,
    pub read_errors: usize,
    pub write_errors: usize,
    pub corruption_errors: usize,
    pub bad_blocks: Vec<u64>,
    pub aborted_early: bool,
}

impl BadBlocksReport {
    pub fn total_errors(&self) -> usize {
        self.read_errors + self.write_errors + self.corruption_errors
    }
}

/// Pattern byte sequences per Rufus `rufus.h` (`pattern[mode]`).
fn patterns_for_mode(mode: BadBlocksMode) -> &'static [&'static [u8]] {
    match mode {
        BadBlocksMode::OnePass => &[&[0x55]],
        BadBlocksMode::TwoPass => &[&[0x55], &[0xaa]],
        BadBlocksMode::FourPassSlc => &[&[0x00], &[0xff], &[0x55], &[0xaa]],
        BadBlocksMode::FourPassMlc => &[&[0x00], &[0xff], &[0x33], &[0xcc]],
        // TLC 24-bit patterns: 0x1C71C7 and 0xE38E38
        BadBlocksMode::FourPassTlc => &[&[0x00], &[0xff], &[0x1c, 0x71, 0xc7], &[0xe3, 0x8e, 0x38]],
    }
}

fn fill_pattern(buf: &mut [u8], pat: &[u8]) {
    if pat.len() == 1 {
        buf.fill(pat[0]);
    } else {
        for (i, b) in buf.iter_mut().enumerate() {
            *b = pat[i % pat.len()];
        }
    }
}

/// Run Rufus-compatible destructive read/write badblocks test on `device`.
pub fn run_badblocks<F>(
    device: &BlockDevice,
    mode: BadBlocksMode,
    detect_fakes: bool,
    block_size: usize,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<BadBlocksReport>
where
    F: FnMut(usize, usize, u64, u64),
{
    if block_size < 4096 || block_size % 4096 != 0 {
        return Err(LufusError::InvalidArgument(format!(
            "badblocks block_size ({block_size}) must be a multiple of 4096"
        )));
    }

    let num_blocks = device.size_bytes() / (block_size as u64);
    let patterns = patterns_for_mode(mode);
    let total_passes = patterns.len();

    let mut report = BadBlocksReport {
        blocks_tested: num_blocks,
        ..Default::default()
    };

    let mut write_buf = AlignedBuffer::new_zeroed(block_size)?;
    let mut read_buf = AlignedBuffer::new_zeroed(block_size)?;

    // Intra-block offset for fake-flash 64-bit block-index stamp (aligned to 8 bytes)
    let stamp_offset = ((block_size / 2) & !7).min(block_size - 8);

    for (pass_idx, pat) in patterns.iter().enumerate() {
        let stamp_blocks = detect_fakes && pass_idx == 0;
        fill_pattern(&mut write_buf, pat);

        // Write phase
        for blk in 0..num_blocks {
            if cancel.load(Ordering::Relaxed) {
                return Err(LufusError::Cancelled);
            }
            if stamp_blocks {
                write_buf[stamp_offset..stamp_offset + 8].copy_from_slice(&blk.to_le_bytes());
            }
            let offset = blk * (block_size as u64);
            if device.write_at(offset, &write_buf).is_err() {
                report.write_errors += 1;
                if !report.bad_blocks.contains(&blk) {
                    report.bad_blocks.push(blk);
                }
                if report.bad_blocks.len() >= BAD_BLOCKS_THRESHOLD {
                    report.aborted_early = true;
                    return Ok(report);
                }
            }
            on_progress(pass_idx + 1, total_passes, blk + 1, num_blocks * 2);
        }

        device.flush()?;

        // Read & verify phase
        for blk in 0..num_blocks {
            if cancel.load(Ordering::Relaxed) {
                return Err(LufusError::Cancelled);
            }
            if stamp_blocks {
                write_buf[stamp_offset..stamp_offset + 8].copy_from_slice(&blk.to_le_bytes());
            }
            let offset = blk * (block_size as u64);
            match device.read_at(offset, &mut read_buf) {
                Ok(n) if n == block_size => {
                    if &read_buf[..] != &write_buf[..] {
                        report.corruption_errors += 1;
                        if !report.bad_blocks.contains(&blk) {
                            report.bad_blocks.push(blk);
                        }
                    }
                }
                _ => {
                    report.read_errors += 1;
                    if !report.bad_blocks.contains(&blk) {
                        report.bad_blocks.push(blk);
                    }
                }
            }

            if report.bad_blocks.len() >= BAD_BLOCKS_THRESHOLD {
                report.aborted_early = true;
                return Ok(report);
            }
            on_progress(
                pass_idx + 1,
                total_passes,
                num_blocks + blk + 1,
                num_blocks * 2,
            );
        }

        report.passes_completed = pass_idx + 1;
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badblocks_passes_on_healthy_backing_file() {
        let path = std::env::temp_dir().join(format!(
            "lufus_bb_test_{}.img",
            std::process::id()
        ));
        std::fs::write(&path, vec![0u8; 65536]).unwrap();

        let dev = BlockDevice::open_rw(&path, false, false).unwrap();
        let cancel = AtomicBool::new(false);
        let rep = run_badblocks(
            &dev,
            BadBlocksMode::TwoPass,
            true,
            4096,
            &cancel,
            |_, _, _, _| {},
        )
        .unwrap();

        assert_eq!(rep.passes_completed, 2);
        assert_eq!(rep.blocks_tested, 16);
        assert_eq!(rep.total_errors(), 0);
        assert!(!rep.aborted_early);

        let _ = std::fs::remove_file(&path);
    }
}
