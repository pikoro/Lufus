# Lufus — Native Linux Port of Rufus 4.16 in Rust

**Repository:** <https://github.com/pikoro/Lufus>

**Lufus** is a native Linux Rust port of Rufus 4.16 with a shared core powering both a GTK4 + libadwaita GUI and a headless CLI, plus standalone native Linux implementations of **`bcdboot`**, **`bcdedit`**, and **`dism`** for full **Windows To Go** creation on Linux.

<p align="center">
  <img src="docs/lufus-main.png" alt="Lufus Main GUI Window" width="460" />
</p>

## Workspace Crates

| Crate | Role |
| :--- | :--- |
| `lufus-core` | Shared domain types, XDG/portable `lufus.toml` settings, bundled asset verification |
| `lufus-ipc` | Newline-delimited JSON-RPC protocol between unprivileged frontends and `lufus-helper` |
| `lufus-disk` | Pure-Rust `sysfs` USB/disk enumerator, `IsHDD()` heuristics, host-disk safety filter, `/proc` lock detector, `O_DIRECT` double-buffered I/O, MBR/GPT partitioning, DD/compressed streaming, fast-zero, `badblocks` + fake-flash detector, Fixed VHD |
| `lufus-boot` | Pure-Rust Large FAT32 formatter, Linux `mkfs.*` dispatcher, MBR/SBR/PBR writers (GRUB2, GRUB4DOS, GPT notice), `FS_IOC_FIEMAP` + Syslinux, FreeDOS 1.4 |
| `lufus-iso` | ISO-9660/UDF scanner & distro heuristics, `fix_config` patcher, `md5sum.txt` + `uefi-md5sum`, `xorriso` extraction/creation |
| `lufus-security` | Parallel MD5/SHA-1/SHA-256/SHA-512 hasher, Authenticode PE256, UEFI DBX + SBAT revocation engine, RSA-2048 verifier |
| `win-bcd` | Pure-Rust Windows Registry (`regf`) hive reader/writer, BCD store model, and `bcdboot` deployer |
| `win-dism` | Offline `unattend.xml` servicing (`SanPolicy=4` -> `SYSTEM` hive), `wimlib-imagex` wrapper, FFU header inspector |
| `lufus-wue` | 4-pass `Autounattend.xml` generator, Win11 24H2 `setup.exe` wrapper, `boot.wim` `LabConfig` patcher, Windows To Go pipeline |
| `lufus-net` | HTTPS-strict `reqwest`/`rustls` downloader, UEFI DBX sync, native Rust Fido ISO catalog |
| `lufus-helper` | Privileged Polkit worker executing disk/format/WTG operations over IPC |
| `lufus-cli` (`lufus`) | Headless CLI frontend |
| `lufus-gui` | Native GTK4 + libadwaita desktop UI (`--features gtk4`) + `.po` i18n |
| `bcdboot-cli`, `bcdedit-cli`, `dism-cli` | Standalone native Linux `bcdboot`, `bcdedit`, and `dism` binaries |

## Building & Running

```bash
# Build all CLI tools, helper, and shared crates (zero C dev headers required)
cargo build --workspace
cargo test --workspace

# Build and run the native GTK4 + libadwaita GUI (requires libgtk-4-dev & libadwaita-1-dev)
cargo run -p lufus-gui --features gtk4
```

### Runtime System Tools (Optional by Feature)
- Formatting: `dosfstools` (`mkfs.fat`), `ntfs-3g` (`mkfs.ntfs`), `exfatprogs` (`mkfs.exfat`), `e2fsprogs` (`mke2fs`), `udftools` (`mkfs.udf`)
- ISO / WIM / VHDX / Testing: `xorriso`, `wimtools` / `wimlib` (`wimlib-imagex`), `qemu-utils` (`qemu-img`), `qemu-system-x86`, `ovmf`
- Polkit policy: copy `polkit/org.lufus.helper.policy` to `/usr/share/polkit-1/actions/` and install `lufus-helper` to `/usr/libexec/lufus-helper`.
