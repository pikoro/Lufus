use clap::Parser;
use std::path::PathBuf;
use uuid::Uuid;
use win_bcd::{run_bcdboot, BcdBootOptions, BcdPartitionLocator, FirmwareTarget};

/// Native Linux implementation of Windows `bcdboot`.
#[derive(Debug, Parser)]
#[command(name = "bcdboot", version, about = "Native Linux bcdboot utility")]
struct Args {
    /// Path to the Windows directory (e.g. `/mnt/wtg/Windows`)
    source: PathBuf,

    /// Firmware target: UEFI, BIOS, or ALL
    #[arg(short = 'f', long = "firmware", default_value = "UEFI")]
    firmware: String,

    /// Mount point of the system/EFI partition
    #[arg(short = 's', long = "system")]
    system: PathBuf,

    /// GPT Disk GUID of the target OS partition (if GPT)
    #[arg(long)]
    disk_guid: Option<Uuid>,

    /// GPT Partition GUID of the target OS partition (if GPT)
    #[arg(long)]
    part_guid: Option<Uuid>,

    /// MBR Disk Signature (hex, e.g. `deadbeef`) of the target OS partition (if MBR)
    #[arg(long)]
    mbr_sig: Option<String>,

    /// MBR Partition byte offset (if MBR)
    #[arg(long)]
    mbr_offset: Option<u64>,

    /// Install Windows UEFI CA 2023 (`EFI_EX` / `Fonts_EX`) boot files
    #[arg(long)]
    bootex: bool,

    /// Offline servicing mode (always offline on Linux)
    #[arg(long)]
    offline: bool,

    /// OS display description in Boot Manager
    #[arg(long, default_value = "Windows 11")]
    description: String,

    /// Preferred locale
    #[arg(short = 'l', long, default_value = "en-US")]
    locale: String,

    /// Verbose logging
    #[arg(short = 'v', long)]
    verbose: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let firmware = match args.firmware.to_ascii_uppercase().as_str() {
        "UEFI" => FirmwareTarget::Uefi,
        "BIOS" => FirmwareTarget::Bios,
        "ALL" => FirmwareTarget::All,
        other => {
            eprintln!("Invalid firmware target '{other}' (expected UEFI, BIOS, or ALL)");
            std::process::exit(1);
        }
    };

    let os_locator = if let (Some(disk_guid), Some(partition_guid)) = (args.disk_guid, args.part_guid)
    {
        BcdPartitionLocator::Gpt {
            disk_guid,
            partition_guid,
        }
    } else if let (Some(sig_hex), Some(offset)) = (args.mbr_sig.as_deref(), args.mbr_offset) {
        let sig = u32::from_str_radix(sig_hex.trim_start_matches("0x"), 16)?;
        BcdPartitionLocator::Mbr {
            disk_signature: sig,
            partition_offset_bytes: offset,
        }
    } else {
        BcdPartitionLocator::BootDevice
    };

    let res = run_bcdboot(&BcdBootOptions {
        windows_dir: args.source,
        system_mount: args.system,
        firmware,
        bootex: args.bootex,
        os_locator,
        boot_locator: BcdPartitionLocator::BootDevice,
        description: args.description,
        locale: args.locale,
    })?;

    println!(
        "Boot files successfully created ({} files copied).",
        res.files_copied
    );
    if args.verbose {
        if let Some(p) = res.uefi_bcd_path {
            println!("  UEFI BCD: {}", p.display());
        }
        if let Some(p) = res.bios_bcd_path {
            println!("  BIOS BCD: {}", p.display());
        }
    }
    Ok(())
}
