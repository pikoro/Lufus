//! Linux `FS_IOC_FIEMAP` physical extent mapper (replaces Windows `FSCTL_GET_RETRIEVAL_POINTERS`
//! in Rufus `src/syslinux/win/ntfssect.c`) and Syslinux v4/v6 installer.

use lufus_core::{LufusError, Result};
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;

/// Linux `FS_IOC_FIEMAP` ioctl (`_IOWR('f', 11, struct fiemap)`).
const FS_IOC_FIEMAP: libc::c_ulong = 0xc020_660b;
const FIEMAP_FLAG_SYNC: u32 = 0x0000_0001;
const FIEMAP_EXTENT_LAST: u32 = 0x0000_0001;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct RawFiemapExtent {
    fe_logical: u64,
    fe_physical: u64,
    fe_length: u64,
    fe_reserved64: [u64; 2],
    fe_flags: u32,
    fe_reserved: [u32; 3],
}

#[repr(C)]
struct RawFiemapRequest {
    fm_start: u64,
    fm_length: u64,
    fm_flags: u32,
    fm_mapped_extents: u32,
    fm_extent_count: u32,
    fm_reserved: u32,
    fm_extents: [RawFiemapExtent; 64],
}

/// Physical byte extent of a file on its underlying block device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileExtent {
    pub logical_offset: u64,
    pub physical_offset: u64,
    pub length: u64,
}

/// Map the on-disk physical extents of `file_path` via Linux `FS_IOC_FIEMAP`.
pub fn map_file_extents(file_path: &Path) -> Result<Vec<FileExtent>> {
    let file = File::open(file_path)?;
    file.sync_all()?;

    let mut extents = Vec::new();
    let mut start: u64 = 0;

    loop {
        let mut req = RawFiemapRequest {
            fm_start: start,
            fm_length: u64::MAX - start,
            fm_flags: FIEMAP_FLAG_SYNC,
            fm_mapped_extents: 0,
            fm_extent_count: 64,
            fm_reserved: 0,
            fm_extents: [RawFiemapExtent::default(); 64],
        };

        let rc = unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP, &mut req) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if req.fm_mapped_extents == 0 {
            break;
        }

        let mut hit_last = false;
        for i in 0..(req.fm_mapped_extents as usize) {
            let e = req.fm_extents[i];
            extents.push(FileExtent {
                logical_offset: e.fe_logical,
                physical_offset: e.fe_physical,
                length: e.fe_length,
            });
            start = e.fe_logical.saturating_add(e.fe_length);
            if (e.fe_flags & FIEMAP_EXTENT_LAST) != 0 {
                hit_last = true;
                break;
            }
        }
        if hit_last {
            break;
        }
    }

    Ok(extents)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyslinuxVersion {
    V4,
    V6,
}

/// Install Syslinux onto `partition_dev` (invoking system `syslinux --install` if available,
/// and staging `mboot.c32` for ReactOS when requested).
pub fn install_syslinux(
    partition_dev: &Path,
    mount_point: Option<&Path>,
    version: SyslinuxVersion,
    resources_dir: &Path,
    install_reactos_mboot: bool,
) -> Result<()> {
    if let Some(mnt) = mount_point {
        if install_reactos_mboot {
            let src = resources_dir.join("syslinux/mboot.c32");
            if src.is_file() {
                fs::copy(src, mnt.join("mboot.c32"))?;
            }
        }
    }

    // Prefer native system `syslinux` installer if present on Linux.
    let status = Command::new("syslinux")
        .arg("--install")
        .arg(partition_dev)
        .output();

    match status {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(LufusError::ExternalTool {
            tool: "syslinux".into(),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(LufusError::Unsupported(
            format!(
                "system `syslinux` binary not installed for Syslinux {:?}; install `syslinux` package",
                version
            ),
        )),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fiemap_maps_regular_file_extents() {
        let tmp = std::env::temp_dir().join(format!(
            "lufus_fiemap_test_{}.bin",
            std::process::id()
        ));
        fs::write(&tmp, vec![0x55u8; 8192]).unwrap();
        // tmpfs may return EOPNOTSUPP for FIEMAP; accept either non-empty extents or EOPNOTSUPP.
        match map_file_extents(&tmp) {
            Ok(exts) => assert!(!exts.is_empty()),
            Err(LufusError::Io(e))
                if e.raw_os_error() == Some(libc::EOPNOTSUPP)
                    || e.raw_os_error() == Some(libc::ENOTTY) => {}
            Err(e) => panic!("unexpected fiemap error: {e}"),
        }
        let _ = fs::remove_file(&tmp);
    }
}
