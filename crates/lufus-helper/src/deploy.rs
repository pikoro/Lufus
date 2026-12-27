use lufus_core::{LinuxDistroPreset, LinuxPreconfigOptions, LufusError, Result};
use lufus_iso::escape_label_spaces;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static MOUNT_SEQ: AtomicU64 = AtomicU64::new(1);

/// RAII temporary mount point that automatically unmounts and removes its directory on drop.
pub struct MountGuard {
    path: PathBuf,
    mounted: bool,
    read_only: bool,
}

impl MountGuard {
    pub fn mount(source: &Path, options: &[&str], prefix: &str) -> Result<Self> {
        let seq = MOUNT_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lufus_{prefix}_{}_{seq}", std::process::id()));
        fs::create_dir_all(&dir)?;

        let read_only = options.iter().any(|&o| o == "ro");
        let mut cmd = Command::new("mount");
        if !options.is_empty() {
            cmd.arg("-o").arg(options.join(","));
        }
        cmd.arg(source).arg(&dir);

        let out = cmd.output()?;
        if !out.status.success() {
            let _ = fs::remove_dir(&dir);
            return Err(LufusError::ExternalTool {
                tool: "mount".into(),
                code: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }

        Ok(Self {
            path: dir,
            mounted: true,
            read_only,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Flush buffers (for writable mounts) and unmount cleanly, returning an error if `umount` fails.
    pub fn unmount(mut self) -> Result<()> {
        if !self.mounted {
            return Ok(());
        }
        if !self.read_only {
            let _ = Command::new("sync").status();
        }
        let out = Command::new("umount").arg(&self.path).output()?;
        self.mounted = false;
        if !out.status.success() {
            let _ = Command::new("umount").args(["-l"]).arg(&self.path).status();
            let _ = fs::remove_dir(&self.path);
            return Err(LufusError::ExternalTool {
                tool: "umount".into(),
                code: out.status.code(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
        let _ = fs::remove_dir(&self.path);
        Ok(())
    }
}

impl Drop for MountGuard {
    fn drop(&mut self) {
        if self.mounted {
            if !self.read_only {
                let _ = Command::new("sync").status();
            }
            let ok = Command::new("umount")
                .arg(&self.path)
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                let _ = Command::new("umount").args(["-l"]).arg(&self.path).status();
            }
            let _ = fs::remove_dir(&self.path);
            self.mounted = false;
        }
    }
}

/// Read kernel `Dirty + Writeback` KiB from `/proc/meminfo` for live USB flush progress.
fn read_dirty_kib() -> u64 {
    let Ok(text) = fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    let mut dirty = 0u64;
    for line in text.lines() {
        if line.starts_with("Dirty:") || line.starts_with("Writeback:") {
            if let Some(val) = line.split_whitespace().nth(1).and_then(|s| s.parse::<u64>().ok()) {
                dirty = dirty.saturating_add(val);
            }
        }
    }
    dirty
}

/// Flush filesystem caches for `mount_path` while reporting live remaining MiB progress.
pub fn sync_with_progress<F>(mount_path: &Path, mut on_progress: F)
where
    F: FnMut(f32, f64),
{
    let initial_kib = read_dirty_kib().max(1);
    let path_owned = mount_path.to_path_buf();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done_bg = std::sync::Arc::clone(&done);

    let handle = std::thread::spawn(move || {
        // `sync -f <mount_path>` flushes just the target filesystem when supported
        let ok = Command::new("sync")
            .arg("-f")
            .arg(&path_owned)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let _ = Command::new("sync").status();
        }
        done_bg.store(true, Ordering::Release);
    });

    while !done.load(Ordering::Acquire) {
        let rem_kib = read_dirty_kib();
        let frac = 1.0 - (rem_kib as f32 / initial_kib as f32).clamp(0.0, 1.0);
        let rem_mib = rem_kib as f64 / 1024.0;
        on_progress(frac, rem_mib);
        std::thread::sleep(std::time::Duration::from_millis(500));
    }

    let _ = handle.join();
    on_progress(1.0, 0.0);
}

/// Recursively calculate the total byte size of regular files under `dir`.
fn compute_tree_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.is_dir() {
            total = total.saturating_add(compute_tree_size(&p));
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

/// Recursively copy all files from `src_root` into `dst_root`, emitting progress callbacks
/// `(bytes_done, bytes_total, current_rel_path)`.
///
/// Handles filesystems without symlink support (FAT32 / exFAT / NTFS) by dereferencing
/// file symlinks when `symlink()` returns an error.
pub fn copy_tree_with_progress<F>(
    src_root: &Path,
    dst_root: &Path,
    mut on_progress: F,
) -> Result<(u64, u64)>
where
    F: FnMut(u64, u64, &str),
{
    let total_bytes = compute_tree_size(src_root).max(1);
    let mut copied_bytes = 0u64;
    let mut copied_files = 0u64;
    let mut last_reported_bytes = 0u64;

    copy_dir_recursive(
        src_root,
        src_root,
        dst_root,
        total_bytes,
        &mut copied_bytes,
        &mut copied_files,
        &mut last_reported_bytes,
        &mut on_progress,
    )?;

    on_progress(copied_bytes, total_bytes, "done");
    Ok((copied_files, copied_bytes))
}

#[allow(clippy::too_many_arguments)]
fn copy_dir_recursive<F>(
    src_root: &Path,
    cur_src: &Path,
    cur_dst: &Path,
    total_bytes: u64,
    copied_bytes: &mut u64,
    copied_files: &mut u64,
    last_reported_bytes: &mut u64,
    on_progress: &mut F,
) -> Result<()>
where
    F: FnMut(u64, u64, &str),
{
    fs::create_dir_all(cur_dst)?;
    for entry in fs::read_dir(cur_src)? {
        let entry = entry?;
        let src_path = entry.path();
        let file_name = entry.file_name();
        let dst_path = cur_dst.join(&file_name);
        let meta = fs::symlink_metadata(&src_path)?;

        if meta.is_dir() {
            copy_dir_recursive(
                src_root,
                &src_path,
                &dst_path,
                total_bytes,
                copied_bytes,
                copied_files,
                last_reported_bytes,
                on_progress,
            )?;
        } else if meta.file_type().is_symlink() {
            if let Ok(target) = fs::read_link(&src_path) {
                if std::os::unix::fs::symlink(&target, &dst_path).is_err() {
                    // Target FS (FAT32/exFAT/NTFS) doesn't support symlinks — dereference regular files
                    if let Ok(resolved_meta) = fs::metadata(&src_path) {
                        if resolved_meta.is_file() {
                            let _ = fs::copy(&src_path, &dst_path);
                        }
                    }
                }
            }
        } else if meta.is_file() {
            let rel = src_path
                .strip_prefix(src_root)
                .unwrap_or(&src_path)
                .to_string_lossy()
                .into_owned();
            let mut reader = fs::File::open(&src_path)?;
            let mut writer = fs::File::create(&dst_path)?;
            let mut buf = vec![0u8; 1024 * 1024]; // 1 MiB chunks for smooth progress
            let mut since_sync = 0usize;
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n])?;
                since_sync += n;
                if since_sync >= 32 * 1024 * 1024 {
                    let _ = writer.sync_data();
                    since_sync = 0;
                }
                *copied_bytes = copied_bytes.saturating_add(n as u64);
                if copied_bytes.saturating_sub(*last_reported_bytes) >= 2 * 1024 * 1024 {
                    *last_reported_bytes = *copied_bytes;
                    on_progress(*copied_bytes, total_bytes, &rel);
                }
            }
            *copied_files += 1;
            if *copied_files % 50 == 0 {
                *last_reported_bytes = *copied_bytes;
                on_progress(*copied_bytes, total_bytes, &rel);
            }
        }
    }
    Ok(())
}

/// Hash a password with SHA-512 crypt (`$6$...`) using `openssl passwd -6` or `mkpasswd -m sha-512`.
fn hash_sha512_password(plaintext: &str) -> Option<String> {
    // Try `openssl passwd -6 -stdin`
    if let Ok(mut child) = Command::new("openssl")
        .args(["passwd", "-6", "-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "{plaintext}");
        }
        if let Ok(out) = child.wait_with_output() {
            if out.status.success() {
                let hash = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if hash.starts_with("$6$") {
                    return Some(hash);
                }
            }
        }
    }

    // Fallback: `mkpasswd -m sha-512 --stdin`
    if let Ok(mut child) = Command::new("mkpasswd")
        .args(["-m", "sha-512", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "{plaintext}");
        }
        if let Ok(out) = child.wait_with_output() {
            if out.status.success() {
                let hash = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if hash.starts_with("$6$") {
                    return Some(hash);
                }
            }
        }
    }

    None
}

/// Inject a kernel boot argument onto `linux` / `linuxefi` / `append` lines in bootloader configs.
fn inject_boot_arg_in_file(path: &Path, arg: &str) -> Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let raw = fs::read_to_string(path)?;
    if raw.contains(arg) {
        return Ok(false);
    }

    let mut changed = false;
    let mut out = String::with_capacity(raw.len() + 256);
    for line in raw.lines() {
        let trimmed = line.trim_start();
        let is_kernel_line = trimmed.starts_with("linux ")
            || trimmed.starts_with("linuxefi ")
            || trimmed.starts_with("linux16 ")
            || trimmed.starts_with("append ");
        if is_kernel_line && !line.contains(arg) {
            if let Some(pos) = line.rfind(" ---") {
                out.push_str(&line[..pos]);
                out.push(' ');
                out.push_str(arg);
                out.push_str(&line[pos..]);
            } else {
                out.push_str(line);
                out.push(' ');
                out.push_str(arg);
            }
            changed = true;
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }

    if changed {
        fs::write(path, out)?;
    }
    Ok(changed)
}

/// Write distro-specific Linux pre-configuration files onto the mounted USB root
/// and patch bootloader configs so the installer automatically loads them.
///
/// Returns relative paths of any modified bootloader files (for `md5sum.txt` updates).
pub fn apply_linux_preconfig(
    usb_root: &Path,
    cfg: &LinuxPreconfigOptions,
    usb_label: &str,
) -> Result<Vec<PathBuf>> {
    use std::fmt::Write as _;

    let preset = cfg
        .distro
        .unwrap_or(LinuxDistroPreset::UbuntuKubuntuAutoinstall);
    let user = cfg
        .username
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("linuxuser");
    let host = cfg
        .hostname
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("lufus-linux");

    let mut modified_rel = Vec::new();

    match preset {
        LinuxDistroPreset::UbuntuKubuntuAutoinstall | LinuxDistroPreset::GenericCloudInit => {
            let mut yaml = String::new();
            let _ = writeln!(yaml, "#cloud-config");
            let _ = writeln!(yaml, "autoinstall:");
            let _ = writeln!(yaml, "  version: 1");
            let _ = writeln!(yaml, "  identity:");
            let _ = writeln!(yaml, "    hostname: {host}");
            let _ = writeln!(yaml, "    username: {user}");
            if let Some(pw) = cfg.user_password.as_deref().filter(|p| !p.is_empty()) {
                let hashed = hash_sha512_password(pw).unwrap_or_else(|| pw.to_string());
                let _ = writeln!(yaml, "    password: \"{hashed}\"");
            }
            if let Some(rpw) = cfg.root_password.as_deref().filter(|p| !p.is_empty()) {
                let _ = writeln!(yaml, "  user-data:");
                let _ = writeln!(yaml, "    chpasswd:");
                let _ = writeln!(yaml, "      expire: false");
                let _ = writeln!(yaml, "      list:");
                let _ = writeln!(yaml, "        - root:{rpw}");
            }
            if let Some(ssid) = cfg.wifi_ssid.as_deref().filter(|w| !w.is_empty()) {
                let psk = cfg.wifi_password.as_deref().unwrap_or("");
                let _ = writeln!(yaml, "  network:");
                let _ = writeln!(yaml, "    version: 2");
                let _ = writeln!(yaml, "    wifis:");
                let _ = writeln!(yaml, "      wl*:");
                let _ = writeln!(yaml, "        dhcp4: true");
                let _ = writeln!(yaml, "        access-points:");
                let _ = writeln!(yaml, "          \"{ssid}\":");
                if !psk.is_empty() {
                    let _ = writeln!(yaml, "            password: \"{psk}\"");
                }
            }

            // Write both /autoinstall.yaml (Ubuntu 24.04+ Subiquity/Calamares) and /nocloud/user-data
            fs::write(usb_root.join("autoinstall.yaml"), &yaml)?;
            let nocloud = usb_root.join("nocloud");
            fs::create_dir_all(&nocloud)?;
            fs::write(nocloud.join("user-data"), &yaml)?;
            fs::write(nocloud.join("meta-data"), format!("instance-id: {host}\nlocal-hostname: {host}\n"))?;

            let boot_arg = "autoinstall ds=nocloud;s=/cdrom/nocloud/";
            for rel in ["boot/grub/grub.cfg", "boot/grub/loopback.cfg", "EFI/BOOT/grub.cfg"] {
                if inject_boot_arg_in_file(&usb_root.join(rel), boot_arg)? {
                    modified_rel.push(PathBuf::from(rel));
                }
            }
        }
        LinuxDistroPreset::FedoraKickstart => {
            let mut ks = String::new();
            let _ = writeln!(ks, "# Generated by Lufus");
            let _ = writeln!(ks, "network --hostname={host}");
            if let Some(rpw) = cfg.root_password.as_deref().filter(|p| !p.is_empty()) {
                if let Some(hashed) = hash_sha512_password(rpw) {
                    let _ = writeln!(ks, "rootpw --iscrypted {hashed}");
                } else {
                    let _ = writeln!(ks, "rootpw --plaintext {rpw}");
                }
            }
            let pw_arg = cfg
                .user_password
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(|p| {
                    if let Some(hashed) = hash_sha512_password(p) {
                        format!(" --password={hashed} --iscrypted")
                    } else {
                        format!(" --password={p} --plaintext")
                    }
                })
                .unwrap_or_default();
            let _ = writeln!(ks, "user --name={user} --groups=wheel{pw_arg}");
            if let Some(ssid) = cfg.wifi_ssid.as_deref().filter(|w| !w.is_empty()) {
                let psk = cfg.wifi_password.as_deref().unwrap_or("");
                let _ = writeln!(ks, "%post");
                let _ = writeln!(
                    ks,
                    "nmcli dev wifi connect \"{ssid}\" password \"{psk}\" || true"
                );
                let _ = writeln!(ks, "%end");
            }

            fs::write(usb_root.join("ks.cfg"), ks)?;
            let escaped = escape_label_spaces(usb_label);
            let boot_arg = format!("inst.ks=hd:LABEL={escaped}:/ks.cfg");
            for rel in [
                "boot/grub/grub.cfg",
                "EFI/BOOT/grub.cfg",
                "isolinux/isolinux.cfg",
            ] {
                if inject_boot_arg_in_file(&usb_root.join(rel), &boot_arg)? {
                    modified_rel.push(PathBuf::from(rel));
                }
            }
        }
        LinuxDistroPreset::DebianPreseed => {
            let mut ps = String::new();
            let _ = writeln!(ps, "# Generated by Lufus");
            let _ = writeln!(ps, "d-i netcfg/get_hostname string {host}");
            let _ = writeln!(ps, "d-i passwd/user-fullname string {user}");
            let _ = writeln!(ps, "d-i passwd/username string {user}");
            if let Some(pw) = cfg.user_password.as_deref().filter(|p| !p.is_empty()) {
                let _ = writeln!(ps, "d-i passwd/user-password password {pw}");
                let _ = writeln!(ps, "d-i passwd/user-password-again password {pw}");
            }
            if let Some(rpw) = cfg.root_password.as_deref().filter(|p| !p.is_empty()) {
                let _ = writeln!(ps, "d-i passwd/root-password password {rpw}");
                let _ = writeln!(ps, "d-i passwd/root-password-again password {rpw}");
            }
            if let Some(ssid) = cfg.wifi_ssid.as_deref().filter(|w| !w.is_empty()) {
                let psk = cfg.wifi_password.as_deref().unwrap_or("");
                let _ = writeln!(ps, "d-i netcfg/wireless_essid string {ssid}");
                if !psk.is_empty() {
                    let _ = writeln!(ps, "d-i netcfg/wireless_security_type select wpa");
                    let _ = writeln!(ps, "d-i netcfg/wireless_wpa string {psk}");
                }
            }

            fs::write(usb_root.join("preseed.cfg"), ps)?;
            let boot_arg = "auto=true priority=critical preseed/file=/cdrom/preseed.cfg";
            for rel in [
                "boot/grub/grub.cfg",
                "isolinux/txt.cfg",
                "isolinux/isolinux.cfg",
            ] {
                if inject_boot_arg_in_file(&usb_root.join(rel), boot_arg)? {
                    modified_rel.push(PathBuf::from(rel));
                }
            }
        }
    }

    Ok(modified_rel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ubuntu_preconfig_writes_autoinstall_and_patches_grub() {
        let dir = std::env::temp_dir().join(format!("lufus_precfg_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("boot/grub")).unwrap();
        fs::write(
            dir.join("boot/grub/grub.cfg"),
            "menuentry \"Kubuntu\" {\n  linux /casper/vmlinuz boot=casper quiet splash ---\n  initrd /casper/initrd\n}\n",
        )
        .unwrap();

        let cfg = LinuxPreconfigOptions {
            distro: Some(LinuxDistroPreset::UbuntuKubuntuAutoinstall),
            username: Some("alice".into()),
            user_password: Some("s3cr3t".into()),
            root_password: Some("r00tpw".into()),
            wifi_ssid: Some("HomeWiFi".into()),
            wifi_password: Some("wpakey123".into()),
            hostname: Some("my-kubuntu".into()),
        };

        let modified = apply_linux_preconfig(&dir, &cfg, "KUBUNTU").unwrap();
        assert_eq!(modified, vec![PathBuf::from("boot/grub/grub.cfg")]);

        let yaml = fs::read_to_string(dir.join("autoinstall.yaml")).unwrap();
        assert!(yaml.contains("username: alice"));
        assert!(yaml.contains("hostname: my-kubuntu"));
        assert!(yaml.contains("\"HomeWiFi\":"));
        assert!(yaml.contains("password: \"wpakey123\""));
        assert!(dir.join("nocloud/user-data").is_file());
        assert!(dir.join("nocloud/meta-data").is_file());

        let grub = fs::read_to_string(dir.join("boot/grub/grub.cfg")).unwrap();
        assert!(grub.contains("autoinstall ds=nocloud;s=/cdrom/nocloud/ ---"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_tree_copies_nested_files_and_reports_progress() {
        let pid = std::process::id();
        let src = std::env::temp_dir().join(format!("lufus_copy_src_{pid}"));
        let dst = std::env::temp_dir().join(format!("lufus_copy_dst_{pid}"));
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);

        fs::create_dir_all(src.join("EFI/BOOT")).unwrap();
        fs::create_dir_all(src.join("casper")).unwrap();
        fs::write(src.join("EFI/BOOT/bootx64.efi"), b"EFI_PAYLOAD").unwrap();
        fs::write(src.join("casper/vmlinuz"), vec![0xABu8; 4096]).unwrap();

        let mut progress_calls = 0usize;
        let (files, bytes) = copy_tree_with_progress(&src, &dst, |_, _, _| {
            progress_calls += 1;
        })
        .unwrap();

        assert_eq!(files, 2);
        assert_eq!(bytes, 11 + 4096);
        assert!(progress_calls >= 1);
        assert_eq!(
            fs::read(dst.join("EFI/BOOT/bootx64.efi")).unwrap(),
            b"EFI_PAYLOAD"
        );
        assert_eq!(fs::read(dst.join("casper/vmlinuz")).unwrap().len(), 4096);

        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }
}
