//! Sector-aligned `O_DIRECT` block device I/O and double-buffered streaming writer
//! (replaces Rufus `winio.h` overlapped I/O and `ms-sys/file.c` aligned sector I/O).

use crate::safety::ProtectedDisks;
use lufus_core::{LufusError, Result};
use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::ops::{Deref, DerefMut};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

const PAGE_ALIGN: usize = 4096;

// Linux block device ioctl numbers (<linux/fs.h>)
const BLKFLSBUF: libc::c_ulong = 0x0000_1261;
const BLKRRPART: libc::c_ulong = 0x0000_125f;
const BLKSSZGET: libc::c_ulong = 0x0000_1268;
const BLKPBSZGET: libc::c_ulong = 0x0000_127b;
const BLKGETSIZE64: libc::c_ulong = 0x8008_1272;

/// 4 KiB page-aligned heap buffer suitable for Linux `O_DIRECT` I/O.
pub struct AlignedBuffer {
    ptr: *mut u8,
    layout: Layout,
}

// SAFETY: `AlignedBuffer` uniquely owns its heap allocation, identical to `Vec<u8>`.
unsafe impl Send for AlignedBuffer {}
unsafe impl Sync for AlignedBuffer {}

impl AlignedBuffer {
    pub fn new_zeroed(size: usize) -> Result<Self> {
        if size == 0 || size % PAGE_ALIGN != 0 {
            return Err(LufusError::InvalidArgument(format!(
                "AlignedBuffer size ({size}) must be a non-zero multiple of {PAGE_ALIGN}"
            )));
        }
        let layout = Layout::from_size_align(size, PAGE_ALIGN)
            .map_err(|e| LufusError::InvalidArgument(e.to_string()))?;
        let ptr = unsafe { alloc_zeroed(layout) };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Ok(Self { ptr, layout })
    }

    pub fn len(&self) -> usize {
        self.layout.size()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Deref for AlignedBuffer {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.layout.size()) }
    }
}

impl DerefMut for AlignedBuffer {
    fn deref_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.layout.size()) }
    }
}

impl Drop for AlignedBuffer {
    fn drop(&mut self) {
        unsafe { dealloc(self.ptr, self.layout) };
    }
}

/// Safe handle to a Linux block device (or regular image file in tests).
pub struct BlockDevice {
    path: PathBuf,
    file: File,
    is_block_dev: bool,
    size_bytes: u64,
    logical_sector_size: u32,
    physical_sector_size: u32,
}

impl BlockDevice {
    /// Open a block device or raw image file for read/write.
    /// Automatically enforces `ProtectedDisks` safety checks on `/dev/*` paths.
    pub fn open_rw(path: &Path, direct_io: bool, exclusive: bool) -> Result<Self> {
        if path.starts_with("/dev") {
            ProtectedDisks::discover().ensure_safe(path)?;
        }

        let mut flags = libc::O_CLOEXEC;
        if direct_io {
            flags |= libc::O_DIRECT;
        }
        if exclusive {
            flags |= libc::O_EXCL;
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(flags)
            .open(path)?;

        Self::from_file(path.to_path_buf(), file)
    }

    /// Open a block device or raw image file read-only.
    pub fn open_ro(path: &Path, direct_io: bool) -> Result<Self> {
        let mut flags = libc::O_CLOEXEC;
        if direct_io {
            flags |= libc::O_DIRECT;
        }

        let file = OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open(path)?;

        Self::from_file(path.to_path_buf(), file)
    }

    fn from_file(path: PathBuf, file: File) -> Result<Self> {
        let meta = file.metadata()?;
        let is_block_dev = meta.file_type().is_block_device();
        let fd = file.as_raw_fd();

        let (size_bytes, logical_sector_size, physical_sector_size) = if is_block_dev {
            let mut size: u64 = 0;
            let mut lss: libc::c_int = 512;
            let mut pss: libc::c_uint = 512;
            unsafe {
                if libc::ioctl(fd, BLKGETSIZE64, &mut size) != 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                let _ = libc::ioctl(fd, BLKSSZGET, &mut lss);
                let _ = libc::ioctl(fd, BLKPBSZGET, &mut pss);
            }
            (size, lss.max(512) as u32, pss.max(512) as u32)
        } else {
            (meta.len(), 512, 512)
        };

        Ok(Self {
            path,
            file,
            is_block_dev,
            size_bytes,
            logical_sector_size,
            physical_sector_size,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    pub fn logical_sector_size(&self) -> u32 {
        self.logical_sector_size
    }

    pub fn physical_sector_size(&self) -> u32 {
        self.physical_sector_size
    }

    /// Read `buf.len()` bytes starting at byte `offset` using `pread`.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let mut total = 0;
        while total < buf.len() {
            let rc = unsafe {
                libc::pread(
                    self.file.as_raw_fd(),
                    buf[total..].as_mut_ptr().cast(),
                    buf.len() - total,
                    (offset + total as u64) as libc::off_t,
                )
            };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err.into());
            }
            if rc == 0 {
                break;
            }
            total += rc as usize;
        }
        Ok(total)
    }

    /// Write all of `buf` starting at byte `offset` using `pwrite`.
    pub fn write_at(&self, offset: u64, buf: &[u8]) -> Result<()> {
        let mut total = 0;
        while total < buf.len() {
            let rc = unsafe {
                libc::pwrite(
                    self.file.as_raw_fd(),
                    buf[total..].as_ptr().cast(),
                    buf.len() - total,
                    (offset + total as u64) as libc::off_t,
                )
            };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err.into());
            }
            if rc == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "short write to block device",
                )
                .into());
            }
            total += rc as usize;
        }
        Ok(())
    }

    /// Flush dirty kernel buffers (`fsync` + `BLKFLSBUF` on block devices).
    pub fn flush(&self) -> Result<()> {
        self.file.sync_all()?;
        if self.is_block_dev {
            let _ = unsafe { libc::ioctl(self.file.as_raw_fd(), BLKFLSBUF) };
        }
        Ok(())
    }

    /// Ask the Linux kernel to re-read the partition table (`BLKRRPART`).
    pub fn reread_partition_table(&self) -> Result<()> {
        self.flush()?;
        if self.is_block_dev {
            let rc = unsafe { libc::ioctl(self.file.as_raw_fd(), BLKRRPART) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        Ok(())
    }
}

/// Stream from `reader` to `device` using two `AlignedBuffer`s (double-buffered reader thread
/// overlapped with aligned block writes, mirroring Rufus `winio.h`).
pub fn stream_write_double_buffered<R, F>(
    mut reader: R,
    device: &BlockDevice,
    chunk_size: usize,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<u64>
where
    R: Read + Send,
    F: FnMut(u64),
{
    if chunk_size == 0 || chunk_size % PAGE_ALIGN != 0 {
        return Err(LufusError::InvalidArgument(format!(
            "chunk_size ({chunk_size}) must be a non-zero multiple of {PAGE_ALIGN}"
        )));
    }

    let (full_tx, full_rx) = mpsc::sync_channel::<Result<(AlignedBuffer, usize)>>(2);
    let (empty_tx, empty_rx) = mpsc::sync_channel::<AlignedBuffer>(2);

    // Seed two reusable page-aligned buffers.
    empty_tx
        .send(AlignedBuffer::new_zeroed(chunk_size)?)
        .map_err(|_| LufusError::Ipc("buffer pool closed".into()))?;
    empty_tx
        .send(AlignedBuffer::new_zeroed(chunk_size)?)
        .map_err(|_| LufusError::Ipc("buffer pool closed".into()))?;

    let sector = device.logical_sector_size() as usize;
    let mut total_written: u64 = 0;

    std::thread::scope(|scope| {
        scope.spawn(move || {
            while let Ok(mut buf) = empty_rx.recv() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let mut filled = 0;
                while filled < buf.len() {
                    match reader.read(&mut buf[filled..]) {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            let _ = full_tx.send(Err(e.into()));
                            return;
                        }
                    }
                }
                if filled == 0 {
                    break;
                }
                // Zero-pad tail to sector/page boundary for O_DIRECT safety.
                let padded = filled.div_ceil(PAGE_ALIGN) * PAGE_ALIGN;
                if padded > filled {
                    buf[filled..padded].fill(0);
                }
                if full_tx.send(Ok((buf, filled))).is_err() {
                    break;
                }
            }
        });

        while let Ok(msg) = full_rx.recv() {
            if cancel.load(Ordering::Relaxed) {
                return Err(LufusError::Cancelled);
            }
            let (buf, valid_bytes) = msg?;
            let write_len = if valid_bytes == buf.len() {
                buf.len()
            } else {
                // Round up to page boundary (which is always a multiple of sector size).
                let align = PAGE_ALIGN.max(sector);
                valid_bytes.div_ceil(align) * align
            };

            device.write_at(total_written, &buf[..write_len])?;
            total_written += valid_bytes as u64;
            on_progress(total_written);

            // Return buffer to reader thread (ignore error if reader already hit EOF).
            let _ = empty_tx.send(buf);
        }

        if cancel.load(Ordering::Relaxed) {
            return Err(LufusError::Cancelled);
        }
        Ok(())
    })?;

    device.flush()?;
    Ok(total_written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn aligned_buffer_is_page_aligned() {
        let buf = AlignedBuffer::new_zeroed(8192).unwrap();
        assert_eq!((buf.as_ptr() as usize) % PAGE_ALIGN, 0);
        assert_eq!(buf.len(), 8192);
    }

    #[test]
    fn double_buffered_stream_writes_exact_payload() {
        let tmp = std::env::temp_dir().join(format!(
            "lufus_block_io_test_{}.img",
            std::process::id()
        ));
        // Create 64 KiB backing file
        std::fs::write(&tmp, vec![0u8; 65536]).unwrap();

        let dev = BlockDevice::open_rw(&tmp, false, false).unwrap();
        let payload: Vec<u8> = (0u8..=255).cycle().take(20_000).collect();
        let cancel = AtomicBool::new(false);
        let mut last_progress = 0;

        let written = stream_write_double_buffered(
            Cursor::new(payload.clone()),
            &dev,
            8192,
            &cancel,
            |n| last_progress = n,
        )
        .unwrap();

        assert_eq!(written, 20_000);
        assert_eq!(last_progress, 20_000);

        let mut verify = vec![0u8; 20_000];
        dev.read_at(0, &mut verify).unwrap();
        assert_eq!(verify, payload);

        let _ = std::fs::remove_file(&tmp);
    }
}
