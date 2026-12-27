use clap::{Parser, Subcommand};
use std::path::PathBuf;
use win_bcd::BcdStore;

/// Native Linux implementation of Windows `bcdedit`.
#[derive(Debug, Parser)]
#[command(name = "bcdedit", version, about = "Native Linux bcdedit utility")]
struct Cli {
    /// Path to the BCD store hive (e.g. `/mnt/esp/EFI/Microsoft/Boot/BCD`)
    #[arg(long)]
    store: PathBuf,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Enumerate all objects and elements in the BCD store
    Enum,
    /// Set an element value on a BCD object (e.g. `set {default} recoveryenabled no`)
    Set {
        /// Object alias (`{bootmgr}`, `{default}`, etc.) or literal `{GUID}`
        id: String,
        /// Element datatype (e.g. `recoveryenabled`, `description`, `timeout`, `path`, `locale`)
        datatype: String,
        /// Value to set (e.g. `no`, `yes`, `30`)
        value: String,
    },
    /// Delete an element value from a BCD object
    DeleteValue {
        /// Object alias or literal `{GUID}`
        id: String,
        /// Element datatype to remove
        datatype: String,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let mut store = BcdStore::open(&cli.store)?;

    match cli.command {
        Commands::Enum => {
            let objects = store.enum_objects();
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&objects)?);
            } else {
                for obj in objects {
                    println!("Object {} (type 0x{:08x})", obj.guid, obj.object_type);
                    println!("--------------------------------");
                    for (k, v) in obj.elements {
                        println!("  {k:<22} {v}");
                    }
                    println!();
                }
            }
        }
        Commands::Set {
            id,
            datatype,
            value,
        } => {
            store.set_element_by_name(&id, &datatype, &value)?;
            store.save(&cli.store)?;
            println!("The operation completed successfully.");
        }
        Commands::DeleteValue { id, datatype } => {
            let removed = store.delete_element_by_name(&id, &datatype)?;
            if removed {
                store.save(&cli.store)?;
                println!("The operation completed successfully.");
            } else {
                eprintln!("Element '{datatype}' not found on '{id}'.");
                std::process::exit(1);
            }
        }
    }

    Ok(())
}
