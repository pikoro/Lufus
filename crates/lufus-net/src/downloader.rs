//! HTTPS-strict HTTP downloader with redirect-downgrade blocking, atomic `.part` writes,
//! and RSA-2048 `.sig` verification (mirrors Rufus 4.16 `src/net.c`).

use lufus_core::{LufusError, Result};
use lufus_security::verify_rsa_sha256_raw;
use reqwest::blocking::Client;
use reqwest::redirect::Policy;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const USER_AGENT: &str = concat!("Lufus/", env!("CARGO_PKG_VERSION"), " (Linux)");

/// Build a `reqwest::blocking::Client` that strictly blocks HTTPS -> HTTP downgrade redirects.
pub fn build_secure_client() -> Result<Client> {
    let policy = Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("too many redirects");
        }
        let was_https = attempt
            .previous()
            .last()
            .is_some_and(|u| u.scheme() == "https");
        if was_https && attempt.url().scheme() != "https" {
            return attempt.error("blocked insecure HTTPS -> HTTP redirect downgrade");
        }
        attempt.follow()
    });

    Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .redirect(policy)
        .build()
        .map_err(|e| LufusError::Io(std::io::Error::other(e.to_string())))
}

/// Download a URL to memory, enforcing HTTPS.
pub fn download_bytes(client: &Client, url: &str) -> Result<Vec<u8>> {
    ensure_https(url)?;
    let resp = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| LufusError::Io(std::io::Error::other(e.to_string())))?;
    resp.bytes()
        .map(|b| b.to_vec())
        .map_err(|e| LufusError::Io(std::io::Error::other(e.to_string())))
}

/// Download `<url>` and `<url>.sig`, verifying the 256-byte RSA-2048 SHA-256 signature
/// against `(modulus_be, exponent)` before returning the verified payload.
pub fn download_signed_bytes(
    client: &Client,
    url: &str,
    modulus_be: &[u8],
    exponent: u32,
) -> Result<Vec<u8>> {
    let data = download_bytes(client, url)?;
    let sig_url = format!("{url}.sig");
    let sig = download_bytes(client, &sig_url)?;
    let valid = verify_rsa_sha256_raw(modulus_be, exponent, &data, &sig)?;
    if !valid {
        return Err(LufusError::SafetyBlocked {
            device: url.to_string(),
            reason: "RSA-2048 signature verification failed".into(),
        });
    }
    Ok(data)
}

/// Stream a URL to `dest_path` atomically via `<dest_path>.part` with progress and cancellation.
pub fn download_to_file<F>(
    client: &Client,
    url: &str,
    dest_path: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<u64>
where
    F: FnMut(u64, Option<u64>),
{
    ensure_https(url)?;
    let mut resp = client
        .get(url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| LufusError::Io(std::io::Error::other(e.to_string())))?;

    let total = resp.content_length();
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let part_path = dest_path.with_extension("part");
    let mut out = File::create(&part_path)?;
    let mut buf = [0u8; 65536];
    let mut done = 0u64;

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(out);
            let _ = fs::remove_file(&part_path);
            return Err(LufusError::Cancelled);
        }
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        done += n as u64;
        on_progress(done, total);
    }

    out.sync_all()?;
    drop(out);
    fs::rename(&part_path, dest_path)?;
    Ok(done)
}

pub fn ensure_https(url: &str) -> Result<()> {
    if !url.starts_with("https://") {
        return Err(LufusError::InvalidArgument(format!(
            "refusing non-HTTPS URL: {url}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_plain_http_urls() {
        assert!(ensure_https("http://example.com/file.iso").is_err());
        assert!(ensure_https("https://example.com/file.iso").is_ok());
    }

    #[test]
    fn builds_secure_client() {
        assert!(build_secure_client().is_ok());
    }
}
