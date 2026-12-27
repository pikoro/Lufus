use clap::{Parser, Subcommand};
use std::path::PathBuf;
use win_dism::{
    apply_offline_unattend, apply_wim_image, get_wim_info, inspect_ffu_header, split_wim,
    OfflineUnattendRequest,
};

/// Native Linux implementation of Windows `dism` offline servicing / WIM / FFU subset.
#[derive(Debug, Parser)]
#[command(name = "dism", version, about = "Native Linux dism utility")]
struct Cli {
    /// Emit machine-readable JSON output where supported
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Apply `offlineServicing` pass from `unattend.xml` to an offline Windows installation
    ApplyUnattend {
        /// Mount point of the offline Windows volume (contains `Windows/`)
        #[arg(long)]
        image: PathBuf,
        /// Path to `unattend.xml`
        #[arg(long)]
        unattend: PathBuf,
    },
    /// Show WIM/ESD image metadata and edition indices (via `wimlib-imagex`)
    GetWimInfo {
        #[arg(long)]
        wim_file: PathBuf,
    },
    /// Apply a WIM/ESD image index to a target mounted volume (via `wimlib-imagex`)
    ApplyImage {
        #[arg(long)]
        image_file: PathBuf,
        #[arg(long)]
        index: u32,
        #[arg(long)]
        apply_dir: PathBuf,
    },
    /// Split a >4 GiB WIM into `.swm` files for FAT32 (default 4094 MiB)
    SplitImage {
        #[arg(long)]
        image_file: PathBuf,
        #[arg(long)]
        swm_file: PathBuf,
        #[arg(long, default_value_t = 4094)]
        file_size_mb: u32,
    },
    /// Inspect an FFU image header
    InspectFfu {
        #[arg(long)]
        image_file: PathBuf,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Commands::ApplyUnattend { image, unattend } => {
            let rep = apply_offline_unattend(&OfflineUnattendRequest {
                windows_root: image,
                unattend_xml: unattend,
            })?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!("Offline unattend applied successfully:");
                println!("  SanPolicy:         {:?}", rep.san_policy_applied);
                println!("  SkuPolicyRequired: {}", rep.sku_policy_required_applied);
                println!("  Panther unattend:  {:?}", rep.panther_unattend_path);
            }
        }
        Commands::GetWimInfo { wim_file } => {
            let info = get_wim_info(&wim_file)?;
            print!("{info}");
        }
        Commands::ApplyImage {
            image_file,
            index,
            apply_dir,
        } => {
            apply_wim_image(&image_file, index, &apply_dir)?;
            println!("Image applied successfully.");
        }
        Commands::SplitImage {
            image_file,
            swm_file,
            file_size_mb,
        } => {
            split_wim(&image_file, &swm_file, file_size_mb)?;
            println!("WIM split completed successfully.");
        }
        Commands::InspectFfu { image_file } => {
            let info = inspect_ffu_header(&image_file)?;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                println!("{info:#?}");
            }
        }
    }
    Ok(())
}
