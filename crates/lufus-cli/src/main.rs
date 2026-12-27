use clap::{Parser, Subcommand, ValueEnum};
use lufus_core::assets::{find_resources_dir, verify_assets};
use lufus_core::{BadBlocksMode, Settings};
use lufus_disk::{
    find_locking_processes, run_badblocks, save_device_to_fixed_vhd, write_image_dd, zero_drive,
    BlockDevice, DiskEnumerator, ProtectedDisks, SysfsEnumerator, DEFAULT_BLOCK_SIZE,
};
use lufus_ipc::{read_message, write_message, HelperMessage, HelperRequest};
use lufus_iso::scan_iso;
use lufus_net::default_catalog_families;
use lufus_security::{check_efi_revocation, hash_file_parallel, parse_dbx_efiauth2};
use std::io::BufReader;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Parser)]
#[command(name = "lufus", version, about = "Native Linux port of Rufus in Rust")]
struct Cli {
    /// Emit machine-readable JSON output where supported
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliBadBlocksMode {
    OnePass,
    TwoPass,
    Slc,
    Mlc,
    Tlc,
}

impl From<CliBadBlocksMode> for BadBlocksMode {
    fn from(m: CliBadBlocksMode) -> Self {
        match m {
            CliBadBlocksMode::OnePass => BadBlocksMode::OnePass,
            CliBadBlocksMode::TwoPass => BadBlocksMode::TwoPass,
            CliBadBlocksMode::Slc => BadBlocksMode::FourPassSlc,
            CliBadBlocksMode::Mlc => BadBlocksMode::FourPassMlc,
            CliBadBlocksMode::Tlc => BadBlocksMode::FourPassTlc,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Check bundled binary payloads and local configuration paths
    Doctor,
    /// Spawn `lufus-helper` (unprivileged) and query its capabilities over IPC
    HelperCheck,
    /// List candidate target storage devices (host OS disks are always excluded)
    List {
        /// Include USB hard drives / SSDs (equivalent to Rufus Alt+F)
        #[arg(long)]
        usb_hdds: bool,
        /// Include non-USB removable drives (equivalent to Rufus Ctrl+Alt+F)
        #[arg(long)]
        non_usb: bool,
        /// Include `/dev/loop*` devices (for loopback testing)
        #[arg(long)]
        loopback: bool,
    },
    /// Show host OS disks protected by the safety filter
    Protected,
    /// List processes currently holding open handles on a device or its mounts
    Locks {
        /// Block device path, e.g. `/dev/sdb`
        device: PathBuf,
    },
    /// Write a raw or compressed disk image (`.img/.iso/.gz/.bz2/.xz/.zst/.zip/.vhd`) in DD mode
    WriteDd {
        /// Path to source image
        image: PathBuf,
        /// Target block device or raw image file
        device: PathBuf,
        /// Use O_DIRECT unbuffered I/O (recommended for real block devices)
        #[arg(long)]
        direct: bool,
    },
    /// Zero a target device (or fast-zero with 0xFF skipping already-erased blocks)
    Zero {
        /// Target block device or raw image file
        device: PathBuf,
        /// Use Rufus fast-zero mode (0xFF, skipping blocks already all 0x00 or 0xFF)
        #[arg(long)]
        fast: bool,
        /// Use O_DIRECT unbuffered I/O
        #[arg(long)]
        direct: bool,
    },
    /// Run destructive bad-blocks and fake-flash capacity check
    Badblocks {
        /// Target block device or raw image file
        device: PathBuf,
        #[arg(long, value_enum, default_value = "one-pass")]
        mode: CliBadBlocksMode,
        /// Stamp each block with its index on pass 0 to detect capacity-spoofed flash
        #[arg(long)]
        detect_fakes: bool,
        /// Use O_DIRECT unbuffered I/O
        #[arg(long)]
        direct: bool,
    },
    /// Save a block device or raw image to a DD-compatible Fixed `.vhd` file
    SaveVhd {
        /// Source block device or raw image file
        source: PathBuf,
        /// Destination `.vhd` path
        output: PathBuf,
    },
    /// Scan an ISO-9660/UDF image and report detected OS/bootloaders/Windows/UEFI properties
    ScanIso {
        /// Path to ISO image
        iso: PathBuf,
    },
    /// Compute MD5, SHA-1, SHA-256 (and optional SHA-512) hashes of an image in parallel
    Hash {
        /// Path to image or file
        file: PathBuf,
        /// Also compute SHA-512 (equivalent to Rufus Alt+H)
        #[arg(long)]
        sha512: bool,
    },
    /// Compute PE256 Authenticode hash of an EFI bootloader and check UEFI DBX revocation
    CheckEfi {
        /// Path to `.efi` binary
        efi: PathBuf,
        /// Architecture DBX file to check against (`x64`, `aarch64`, `ia32`, `arm`)
        #[arg(long, default_value = "x64")]
        arch: String,
    },
    /// Show the native Rust Fido ISO catalog (Windows 10/11 & UEFI Shell)
    Catalog,
}

fn format_size(bytes: u64) -> String {
    const GIB: f64 = 1_073_741_824.0;
    const MIB: f64 = 1_048_576.0;
    if bytes as f64 >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB)
    } else {
        format!("{:.1} MiB", bytes as f64 / MIB)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Doctor => {
            let config_path = Settings::resolve_path()?;
            let res_dir = find_resources_dir();
            let missing = res_dir
                .as_deref()
                .map(verify_assets)
                .unwrap_or_else(|| lufus_core::assets::REQUIRED_ASSETS.to_vec());

            if cli.json {
                let payload = serde_json::json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "config_path": config_path,
                    "resources_dir": res_dir,
                    "missing_assets": missing,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                println!("Lufus {}", env!("CARGO_PKG_VERSION"));
                println!("Config path:   {}", config_path.display());
                match &res_dir {
                    Some(dir) => println!("Resources dir: {}", dir.display()),
                    None => println!("Resources dir: NOT FOUND"),
                }
                if missing.is_empty() {
                    println!(
                        "Assets:        OK ({} required payloads verified)",
                        lufus_core::assets::REQUIRED_ASSETS.len()
                    );
                } else {
                    println!("Assets:        MISSING {} files:", missing.len());
                    for m in &missing {
                        println!("  - {m}");
                    }
                }
            }

            if !missing.is_empty() {
                std::process::exit(1);
            }
        }
        Commands::HelperCheck => {
            let exe = std::env::current_exe()?;
            let helper = exe
                .parent()
                .map(|p| p.join("lufus-helper"))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| "lufus-helper".into());

            let mut child = Command::new(&helper)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()?;

            let mut stdin = child.stdin.take().unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap());

            write_message(&mut stdin, &HelperRequest::GetCapabilities)?;
            let reply: HelperMessage = read_message(&mut stdout)?;
            drop(stdin);
            let _ = child.wait();

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&reply)?);
            } else {
                println!("{reply:#?}");
            }
        }
        Commands::List {
            usb_hdds,
            non_usb,
            loopback,
        } => {
            let enumerator = SysfsEnumerator {
                include_loopback: loopback,
            };
            let devices = enumerator.list_drives(usb_hdds, non_usb)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&devices)?);
            } else if devices.is_empty() {
                println!("No eligible target devices found.");
            } else {
                for d in &devices {
                    println!(
                        "{:<14} {:>10}  {}{}  usb={} uasp={} speed={:?} hdd={} mounts={:?}",
                        d.device_path.display(),
                        format_size(d.size_bytes),
                        if d.vendor.is_empty() {
                            String::new()
                        } else {
                            format!("{} ", d.vendor)
                        },
                        d.model,
                        d.is_usb,
                        d.is_uasp,
                        d.usb_speed,
                        d.is_hdd_heuristic,
                        d.mounted_partitions
                    );
                }
            }
        }
        Commands::Protected => {
            let protected = ProtectedDisks::discover();
            let list: Vec<&str> = protected.iter().collect();
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                println!("Protected host OS disks (blocked from writes):");
                for d in list {
                    println!("  - /dev/{d}");
                }
            }
        }
        Commands::Locks { device } => {
            let enumerator = SysfsEnumerator {
                include_loopback: true,
            };
            let mounts = enumerator
                .list_drives(true, true)
                .unwrap_or_default()
                .into_iter()
                .find(|d| d.device_path == device)
                .map(|d| d.mounted_partitions)
                .unwrap_or_default();

            let procs = find_locking_processes(&device, &mounts);
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&procs)?);
            } else if procs.is_empty() {
                println!("No locking processes detected for {}.", device.display());
            } else {
                for p in procs {
                    println!("PID {:<6} {:<16} {:?}", p.pid, p.name, p.matched_paths);
                }
            }
        }
        Commands::WriteDd {
            image,
            device,
            direct,
        } => {
            let dev = BlockDevice::open_rw(&device, direct, direct)?;
            let cancel = AtomicBool::new(false);
            let written = write_image_dd(&image, &dev, &cancel, |_| {})?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "device": device,
                        "image": image,
                        "bytes_written": written,
                    }))?
                );
            } else {
                println!(
                    "Wrote {} ({written} bytes) to {}",
                    format_size(written),
                    device.display()
                );
            }
        }
        Commands::Zero {
            device,
            fast,
            direct,
        } => {
            let dev = BlockDevice::open_rw(&device, direct, direct)?;
            let cancel = AtomicBool::new(false);
            let skipped = zero_drive(&dev, fast, &cancel, |_, _| {})?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "device": device,
                        "fast_zero": fast,
                        "skipped_bytes": skipped,
                    }))?
                );
            } else {
                println!(
                    "Zeroed {} (fast={fast}, skipped {} already-erased)",
                    device.display(),
                    format_size(skipped)
                );
            }
        }
        Commands::Badblocks {
            device,
            mode,
            detect_fakes,
            direct,
        } => {
            let dev = BlockDevice::open_rw(&device, direct, direct)?;
            let cancel = AtomicBool::new(false);
            let report = run_badblocks(
                &dev,
                mode.into(),
                detect_fakes,
                DEFAULT_BLOCK_SIZE,
                &cancel,
                |_, _, _, _| {},
            )?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Badblocks complete: {} passes, {} blocks, {} errors (read={}, write={}, corruption={})",
                    report.passes_completed,
                    report.blocks_tested,
                    report.total_errors(),
                    report.read_errors,
                    report.write_errors,
                    report.corruption_errors
                );
            }
            if report.total_errors() > 0 {
                std::process::exit(1);
            }
        }
        Commands::SaveVhd { source, output } => {
            let dev = BlockDevice::open_ro(&source, false)?;
            let cancel = AtomicBool::new(false);
            let written = save_device_to_fixed_vhd(&dev, &output, &cancel, |_, _| {})?;
            println!(
                "Saved {} to Fixed VHD {} ({written} bytes including 512B footer)",
                source.display(),
                output.display()
            );
        }
        Commands::ScanIso { iso } => {
            let report = scan_iso(&iso)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("ISO Label:     {}", report.label);
                println!("UDF:           {}", report.is_udf);
                println!("ISOHybrid:     {}", report.is_isohybrid);
                println!("El Torito:     {}", report.is_el_torito);
                println!("EFI:           {} {:?}", report.has_efi, report.efi_arches);
                println!(
                    "Windows:       bootmgr={} bootmgr.efi={} install={:?} boot.wim={}",
                    report.has_bootmgr,
                    report.has_bootmgr_efi,
                    report.win_install_path,
                    report.has_boot_wim
                );
                println!(
                    "Linux/Boot:    grub2={} grub4dos={} syslinux={} persistence={:?}",
                    report.has_grub2,
                    report.has_grub4dos,
                    report.has_syslinux,
                    report.persistence_style
                );
                println!(
                    "Files:         {} ({}, >4GiB={})",
                    report.file_count,
                    format_size(report.total_bytes),
                    report.has_large_file_gt_4gb
                );
            }
        }
        Commands::Hash { file, sha512 } => {
            let cancel = AtomicBool::new(false);
            let hashes = hash_file_parallel(&file, sha512, &cancel, |_, _| {})?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&hashes)?);
            } else {
                println!("Bytes:   {}", hashes.bytes);
                println!("MD5:     {}", hashes.md5);
                println!("SHA-1:   {}", hashes.sha1);
                println!("SHA-256: {}", hashes.sha256);
                if let Some(s512) = hashes.sha512 {
                    println!("SHA-512: {s512}");
                }
            }
        }
        Commands::CheckEfi { efi, arch } => {
            let pe_bytes = std::fs::read(&efi)?;
            let dbx = find_resources_dir()
                .map(|d| d.join(format!("dbx/dbx_{arch}.efiauth2")))
                .filter(|p| p.is_file())
                .and_then(|p| std::fs::read(p).ok())
                .and_then(|b| parse_dbx_efiauth2(&b).ok());
            let report = check_efi_revocation(&pe_bytes, dbx.as_ref(), None)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("PE256:        {}", report.pe256_hex);
                println!("PE64:         {}", report.is_pe64);
                println!("Authenticode: {}", report.has_authenticode_sig);
                println!(
                    "Revoked:      {} ({:?})",
                    report.is_revoked(),
                    report.revocations
                );
            }
            if report.is_revoked() {
                std::process::exit(1);
            }
        }
        Commands::Catalog => {
            let items = default_catalog_families();
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&items)?);
            } else {
                for item in items {
                    println!(
                        "{:<12} {:<8} {:<26} {:?}  {}",
                        item.product,
                        item.release,
                        item.edition,
                        item.arch,
                        item.download_url.as_deref().unwrap_or("(dynamic MS catalog)")
                    );
                }
            }
        }
    }

    Ok(())
}
