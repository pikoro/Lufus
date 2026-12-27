//! Raw DD, compressed image streaming (`.gz`, `.bz2`, `.xz`, `.zst`, `.zip`, fixed `.vhd`),
//! and normal / fast-zero drive wiping (mirrors Rufus `format.c:WriteDrive()`).

use crate::block_io::{stream_write_double_buffered, AlignedBuffer, BlockDevice};
use crate::vhd::is_fixed_vhd_footer;
use lufus_core::{LufusError, Result};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub const DEFAULT_DD_CHUNK_SIZE: usize = 4 * 1024 * 1024; // 4 MiB page-aligned

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Raw,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
    Zip,
    FixedVhd,
}

/// Detect compression / container format from magic bytes and tail footers.
pub fn detect_image_format(path: &Path) -> Result<ImageFormat> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut head = [0u8; 8];
    let n = f.read(&mut head)?;

    if n >= 2 && head[0] == 0x1f && head[1] == 0x8b {
        return Ok(ImageFormat::Gzip);
    }
    if n >= 3 && &head[0..3] == b"BZh" {
        return Ok(ImageFormat::Bzip2);
    }
    if n >= 6 && head[0..6] == [0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00] {
        return Ok(ImageFormat::Xz);
    }
    if n >= 4 && head[0..4] == [0x28, 0xb5, 0x2f, 0xfd] {
        return Ok(ImageFormat::Zstd);
    }
    if n >= 4 && head[0..4] == [0x50, 0x4b, 0x03, 0x04] {
        return Ok(ImageFormat::Zip);
    }

    // Check for 512-byte Fixed VHD footer at EOF
    if len > 512 {
        f.seek(SeekFrom::End(-512))?;
        let mut footer = [0u8; 512];
        if f.read_exact(&mut footer).is_ok() && is_fixed_vhd_footer(&footer) {
            return Ok(ImageFormat::FixedVhd);
        }
    }

    Ok(ImageFormat::Raw)
}

/// Stream a raw or compressed disk image directly to `device` using double-buffered aligned writes.
pub fn write_image_dd<F>(
    image_path: &Path,
    device: &BlockDevice,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<u64>
where
    F: FnMut(u64),
{
    let fmt = detect_image_format(image_path)?;
    let file = File::open(image_path)?;
    let file_len = file.metadata()?.len();

    match fmt {
        ImageFormat::Raw => stream_write_double_buffered(
            file,
            device,
            DEFAULT_DD_CHUNK_SIZE,
            cancel,
            on_progress,
        ),
        ImageFormat::FixedVhd => {
            // Fixed VHD is raw sectors followed by a 512-byte footer.
            let payload = file.take(file_len.saturating_sub(512));
            stream_write_double_buffered(
                payload,
                device,
                DEFAULT_DD_CHUNK_SIZE,
                cancel,
                on_progress,
            )
        }
        ImageFormat::Gzip => {
            let dec = flate2::read::GzDecoder::new(BufReader::new(file));
            stream_write_double_buffered(dec, device, DEFAULT_DD_CHUNK_SIZE, cancel, on_progress)
        }
        ImageFormat::Bzip2 => {
            let dec = bzip2_rs::DecoderReader::new(BufReader::new(file));
            stream_write_double_buffered(dec, device, DEFAULT_DD_CHUNK_SIZE, cancel, on_progress)
        }
        ImageFormat::Zstd => {
            let dec = ruzstd::StreamingDecoder::new(BufReader::new(file))
                .map_err(|e| LufusError::Io(std::io::Error::other(e.to_string())))?;
            stream_write_double_buffered(dec, device, DEFAULT_DD_CHUNK_SIZE, cancel, on_progress)
        }
        ImageFormat::Xz => {
            // Stream via a piped background thread since `lzma_rs::xz_decompress` takes `Read` + `Write`.
            let (mut rx, mut tx) = std::io::pipe()?;
            let reader_handle = std::thread::spawn(move || {
                let mut br = BufReader::new(file);
                lzma_rs::xz_decompress(&mut br, &mut tx)
            });
            let written = stream_write_double_buffered(
                &mut rx,
                device,
                DEFAULT_DD_CHUNK_SIZE,
                cancel,
                on_progress,
            );
            drop(rx);
            let dec_res = reader_handle
                .join()
                .map_err(|_| LufusError::Ipc("xz decoder thread panicked".into()))?;
            if let Err(e) = dec_res {
                if !cancel.load(Ordering::Relaxed) {
                    return Err(LufusError::Io(std::io::Error::other(e.to_string())));
                }
            }
            written
        }
        ImageFormat::Zip => {
            let mut archive = zip::ZipArchive::new(file)
                .map_err(|e| LufusError::Io(std::io::Error::other(e.to_string())))?;
            if archive.is_empty() {
                return Err(LufusError::InvalidArgument("ZIP archive is empty".into()));
            }
            let entry = archive
                .by_index(0)
                .map_err(|e| LufusError::Io(std::io::Error::other(e.to_string())))?;
            stream_write_double_buffered(entry, device, DEFAULT_DD_CHUNK_SIZE, cancel, on_progress)
        }
    }
}

/// Wipe a drive with `0x00` (normal) or `0xFF` (fast-zero, skipping blocks already all `0x00` or `0xFF`,
/// mirroring Rufus `format.c:WriteDrive(..., TRUE)`).
pub fn zero_drive<F>(
    device: &BlockDevice,
    fast_zero: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<u64>
where
    F: FnMut(u64, u64),
{
    let total = device.size_bytes();
    let chunk_size = (1024 * 1024usize).min((total as usize / 4096).max(1) * 4096);
    let mut fill_buf = AlignedBuffer::new_zeroed(chunk_size)?;
    if fast_zero {
        fill_buf.fill(0xff);
    }
    let mut read_buf = if fast_zero {
        Some(AlignedBuffer::new_zeroed(chunk_size)?)
    } else {
        None
    };

    let mut offset: u64 = 0;
    let mut skipped_bytes: u64 = 0;

    while offset < total {
        if cancel.load(Ordering::Relaxed) {
            return Err(LufusError::Cancelled);
        }
        let rem = (total - offset) as usize;
        let len = (rem.min(chunk_size) / 4096) * 4096;
        if len == 0 {
            break;
        }

        let mut should_write = true;
        if let Some(rb) = read_buf.as_mut() {
            let n = device.read_at(offset, &mut rb[..len])?;
            if n == len {
                let first = rb[0];
                if (first == 0x00 || first == 0xff) && rb[..len].iter().all(|&b| b == first) {
                    should_write = false;
                    skipped_bytes += len as u64;
                }
            }
        }

        if should_write {
            device.write_at(offset, &fill_buf[..len])?;
        }

        offset += len as u64;
        on_progress(offset, total);
    }

    device.flush()?;
    Ok(skipped_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn streams_gzip_image_to_backing_file() {
        let pid = std::process::id();
        let gz_path = std::env::temp_dir().join(format!("lufus_dd_test_{pid}.img.gz"));
        let dst_path = std::env::temp_dir().join(format!("lufus_dd_dst_{pid}.img"));

        let payload: Vec<u8> = (0u8..=255).cycle().take(16384).collect();
        {
            let f = File::create(&gz_path).unwrap();
            let mut enc = GzEncoder::new(f, Compression::fast());
            enc.write_all(&payload).unwrap();
            enc.finish().unwrap();
        }
        std::fs::write(&dst_path, vec![0u8; 32768]).unwrap();

        assert_eq!(detect_image_format(&gz_path).unwrap(), ImageFormat::Gzip);
        let dev = BlockDevice::open_rw(&dst_path, false, false).unwrap();
        let cancel = AtomicBool::new(false);
        let written = write_image_dd(&gz_path, &dev, &cancel, |_| {}).unwrap();
        assert_eq!(written, 16384);

        let mut verify = vec![0u8; 16384];
        dev.read_at(0, &mut verify).unwrap();
        assert_eq!(verify, payload);

        let _ = std::fs::remove_file(&gz_path);
        let _ = std::fs::remove_file(&dst_path);
    }

    #[test]
    fn fast_zero_skips_already_zeroed_blocks() {
        let dst_path = std::env::temp_dir().join(format!(
            "lufus_zero_test_{}.img",
            std::process::id()
        ));
        // 32 KiB: first 16 KiB zeroed, second 16 KiB dirty
        let mut data = vec![0u8; 32768];
        data[16384..].fill(0x42);
        std::fs::write(&dst_path, &data).unwrap();

        let dev = BlockDevice::open_rw(&dst_path, false, false).unwrap();
        let cancel = AtomicBool::new(false);
        let skipped = zero_drive(&dev, true, &cancel, |_, _| {}).unwrap();
        assert_eq!(skipped, 0); // single 32 KiB chunk contained dirty bytes -> overwritten with 0xFF

        let mut verify = vec![0u8; 32768];
        dev.read_at(0, &mut verify).unwrap();
        assert!(verify.iter().all(|&b| b == 0xff));

        // Second pass skips everything since it's all 0xFF
        let skipped2 = zero_drive(&dev, true, &cancel, |_, _| {}).unwrap();
        assert_eq!(skipped2, 32768);

        let _ = std::fs::remove_file(&dst_path);
    }
}
