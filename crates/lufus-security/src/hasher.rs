//! Parallel multi-algorithm file hasher (MD5, SHA-1, SHA-256, optional SHA-512)
//! mirroring Rufus 4.16 `src/hash.c:HashThread()`.

use lufus_core::{LufusError, Result};
use md5::{Digest as _, Md5};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

const HASH_CHUNK_SIZE: usize = 1024 * 1024; // 1 MiB

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHashes {
    pub bytes: u64,
    pub md5: String,
    pub sha1: String,
    pub sha256: String,
    pub sha512: Option<String>,
}

/// Format raw digest bytes as lowercase hexadecimal.
pub fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Compute MD5, SHA-1, SHA-256, and optionally SHA-512 of `path` in parallel worker threads
/// reading the file once in 1 MiB chunks.
pub fn hash_file_parallel<F>(
    path: &Path,
    include_sha512: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<FileHashes>
where
    F: FnMut(u64, u64),
{
    let mut file = File::open(path)?;
    let total = file.metadata()?.len();

    let (tx_md5, rx_md5) = mpsc::sync_channel::<Arc<Vec<u8>>>(4);
    let (tx_sha1, rx_sha1) = mpsc::sync_channel::<Arc<Vec<u8>>>(4);
    let (tx_sha256, rx_sha256) = mpsc::sync_channel::<Arc<Vec<u8>>>(4);
    let (tx_sha512, rx_sha512) = if include_sha512 {
        let (tx, rx) = mpsc::sync_channel::<Arc<Vec<u8>>>(4);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };

    let h_md5 = std::thread::spawn(move || {
        let mut h = Md5::new();
        while let Ok(chunk) = rx_md5.recv() {
            h.update(&chunk[..]);
        }
        to_hex(&h.finalize())
    });

    let h_sha1 = std::thread::spawn(move || {
        let mut h = Sha1::new();
        while let Ok(chunk) = rx_sha1.recv() {
            h.update(&chunk[..]);
        }
        to_hex(&h.finalize())
    });

    let h_sha256 = std::thread::spawn(move || {
        let mut h = Sha256::new();
        while let Ok(chunk) = rx_sha256.recv() {
            h.update(&chunk[..]);
        }
        to_hex(&h.finalize())
    });

    let h_sha512 = rx_sha512.map(|rx| {
        std::thread::spawn(move || {
            let mut h = Sha512::new();
            while let Ok(chunk) = rx.recv() {
                h.update(&chunk[..]);
            }
            to_hex(&h.finalize())
        })
    });

    let mut done = 0u64;
    let mut buf = vec![0u8; HASH_CHUNK_SIZE];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(LufusError::Cancelled);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let arc = Arc::new(buf[..n].to_vec());
        let _ = tx_md5.send(Arc::clone(&arc));
        let _ = tx_sha1.send(Arc::clone(&arc));
        let _ = tx_sha256.send(Arc::clone(&arc));
        if let Some(tx) = &tx_sha512 {
            let _ = tx.send(arc);
        }
        done += n as u64;
        on_progress(done, total);
    }

    drop(tx_md5);
    drop(tx_sha1);
    drop(tx_sha256);
    drop(tx_sha512);

    Ok(FileHashes {
        bytes: done,
        md5: h_md5.join().unwrap(),
        sha1: h_sha1.join().unwrap(),
        sha256: h_sha256.join().unwrap(),
        sha512: h_sha512.map(|h| h.join().unwrap()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_known_hashes_for_hello_world() {
        let tmp = std::env::temp_dir().join(format!(
            "lufus_hash_test_{}.txt",
            std::process::id()
        ));
        std::fs::write(&tmp, b"hello world").unwrap();
        let cancel = AtomicBool::new(false);
        let h = hash_file_parallel(&tmp, true, &cancel, |_, _| {}).unwrap();
        assert_eq!(h.bytes, 11);
        assert_eq!(h.md5, "5eb63bbbe01eeed093cb22bb8f5acdc3");
        assert_eq!(h.sha1, "2aae6c35c94fcfb415dbe95f408b9ce91ee846ed");
        assert_eq!(
            h.sha256,
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );
        assert!(h.sha512.is_some());
        let _ = std::fs::remove_file(&tmp);
    }
}
