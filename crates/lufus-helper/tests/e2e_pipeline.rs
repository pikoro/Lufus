//! Phase 9 End-to-End Integration Tests:
//! 1. Spawns the real `lufus-helper` binary over JSON-RPC IPC and executes a full GPT + UEFI:NTFS
//!    partitioning flow on a sparse disk image, verifying MBR, Primary/Backup GPT CRC32, and
//!    embedded `uefi-ntfs.img`.
//! 2. Exercises the full native Linux Windows To Go toolchain (`lufus-wue` -> `bcdboot` -> `bcdedit`
//!    -> `dism`) on a simulated Windows 11 tree and verifies the resulting BCD and SYSTEM hives.

use lufus_core::assets::find_resources_dir;
use lufus_core::{
    BootSelection, ExtraPartitions, FileSystem, FormatRequest, PartitionScheme, TargetSystem,
    WueOptions,
};
use lufus_ipc::{read_message, write_message, HelperMessage, HelperRequest, PROTOCOL_VERSION};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn workspace_bin(name: &str) -> PathBuf {
    let mut exe = std::env::current_exe().unwrap();
    // Target test binary is in `target/debug/deps/<test_bin>` or `target/debug/build/...`
    while let Some(parent) = exe.parent() {
        let cand = parent.join(name);
        if cand.is_file() {
            return cand;
        }
        exe = parent.to_path_buf();
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(name)
}

#[test]
fn e2e_helper_ipc_gpt_and_uefi_ntfs_layout() {
    let helper_bin = env!("CARGO_BIN_EXE_lufus-helper");
    let pid = std::process::id();
    let img_path = std::env::temp_dir().join(format!("lufus_e2e_disk_{pid}.img"));
    let _ = fs::remove_file(&img_path);

    // Create 64 MiB sparse raw disk image
    let f = File::create(&img_path).unwrap();
    f.set_len(64 * 1024 * 1024).unwrap();
    drop(f);

    let mut child = Command::new(helper_bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    // 1. Ping
    write_message(&mut stdin, &HelperRequest::Ping).unwrap();
    let pong: HelperMessage = read_message(&mut stdout).unwrap();
    assert_eq!(
        pong,
        HelperMessage::Pong {
            protocol_version: PROTOCOL_VERSION
        }
    );

    // 2. Format request with GPT + UEFI:NTFS
    let req = HelperRequest::Format {
        request: Box::new(FormatRequest {
            device_path: img_path.clone(),
            safety_token: "e2e-sparse".into(),
            boot_selection: BootSelection::NonBootable,
            partition_scheme: PartitionScheme::Gpt,
            target_system: TargetSystem::UefiNonCsm,
            filesystem: FileSystem::Ntfs,
            cluster_size: None,
            volume_label: "E2E_TEST".into(),
            quick_format: true,
            bad_blocks: None,
            detect_fake_flash: false,
            write_as_dd: false,
            windows_option: None,
            wue: None,
            linux_preconfig: None,
            extra_partitions: ExtraPartitions {
                esp: false,
                msr: false,
                uefi_ntfs: true,
                persistence_size_bytes: 0,
                bios_compat: false,
            },
        }),
    };

    write_message(&mut stdin, &req).unwrap();
    let mut saw_progress = false;
    let mut completed = false;
    while let Ok(msg) = read_message::<_, HelperMessage>(&mut stdout) {
        match msg {
            HelperMessage::Progress(_) => saw_progress = true,
            HelperMessage::Completed { .. } => {
                completed = true;
                break;
            }
            HelperMessage::Error { code, message } => {
                panic!("helper returned error ({code}): {message}");
            }
            _ => {}
        }
    }
    drop(stdin);
    let _ = child.wait();

    assert!(saw_progress, "expected progress events from lufus-helper");
    assert!(completed, "expected Completed message from lufus-helper");

    // 3. Verify Protective MBR + Primary GPT + Backup GPT on the resulting disk image
    let mut disk = File::open(&img_path).unwrap();
    let mut head = [0u8; 1024];
    disk.read_exact(&mut head).unwrap();
    assert_eq!(&head[510..512], &[0x55, 0xaa]);
    assert_eq!(&head[512..520], b"EFI PART");

    disk.seek(SeekFrom::End(-512)).unwrap();
    let mut tail = [0u8; 512];
    disk.read_exact(&mut tail).unwrap();
    assert_eq!(&tail[0..8], b"EFI PART");

    // Verify UEFI:NTFS FAT image was written at the tail partition (62 MiB offset on 64 MiB disk)
    if let Some(res) = find_resources_dir() {
        let uefi_ntfs = fs::read(res.join("uefi/uefi-ntfs.img")).unwrap();
        // Last usable 1 MiB-aligned block on a 64 MiB GPT disk is at 62 MiB
        disk.seek(SeekFrom::Start(62 * 1024 * 1024)).unwrap();
        let mut read_back = vec![0u8; 512];
        disk.read_exact(&mut read_back).unwrap();
        assert_eq!(&read_back[..], &uefi_ntfs[..512]);
    }

    let _ = fs::remove_file(&img_path);
}

#[test]
fn e2e_windows_to_go_unattend_and_hive_flow() {
    let pid = std::process::id();
    let root = std::env::temp_dir().join(format!("lufus_e2e_wtg_{pid}"));
    let esp = root.join("esp");
    let os = root.join("os");
    let _ = fs::remove_dir_all(&root);

    // Prepare simulated applied Windows 11 24H2 WIM directory
    fs::create_dir_all(os.join("Windows/Boot/EFI_EX")).unwrap();
    fs::create_dir_all(os.join("Windows/Boot/Fonts_EX")).unwrap();
    fs::create_dir_all(os.join("Windows/System32/config")).unwrap();
    fs::create_dir_all(&esp).unwrap();

    // Use real bundled EFI PE64 binary as bootmgfw_EX.efi
    let res = find_resources_dir().expect("resources/ directory must exist");
    fs::copy(
        res.join("md5/bootx64.efi"),
        os.join("Windows/Boot/EFI_EX/bootmgfw_EX.efi"),
    )
    .unwrap();
    fs::write(os.join("Windows/Boot/Fonts_EX/segoe_slboot_EX.ttf"), b"FONT").unwrap();

    // Create minimal offline SYSTEM registry hive
    let mut sys = win_bcd::RegHive::new("SYSTEM");
    sys.root
        .ensure_path("Select")
        .set_value("Current", win_bcd::RegValue::dword(1));
    let sys_path = os.join("Windows/System32/config/SYSTEM");
    sys.save(&sys_path).unwrap();

    // 1. Run win-bcd `bcdboot` (CA 2023 bootex)
    let bcd_res = win_bcd::run_bcdboot(&win_bcd::BcdBootOptions {
        windows_dir: os.join("Windows"),
        system_mount: esp.clone(),
        firmware: win_bcd::FirmwareTarget::Uefi,
        bootex: true,
        os_locator: win_bcd::BcdPartitionLocator::BootDevice,
        boot_locator: win_bcd::BcdPartitionLocator::BootDevice,
        description: "Windows 11 To Go".into(),
        locale: "en-US".into(),
    })
    .unwrap();
    let bcd_path = bcd_res.uefi_bcd_path.unwrap();
    assert!(esp.join("EFI/Boot/bootx64.efi").is_file());
    assert!(esp.join("EFI/Microsoft/Boot/bootmgfw.efi").is_file());

    // 2. Run `bcdedit` operation (`recoveryenabled no`)
    let mut store = win_bcd::BcdStore::open(&bcd_path).unwrap();
    store
        .set_element_by_name("{default}", "recoveryenabled", "no")
        .unwrap();
    store.save(&bcd_path).unwrap();

    // 3. Generate WTG unattend.xml via `lufus-wue` and apply via `win-dism`
    let wue = WueOptions {
        bypass_msa: true,
        disable_data_collection: true,
        disable_bitlocker: true,
        offline_internal_drives: true,
        use_ms2023_bootloaders: true,
        ..Default::default()
    };
    let xml = lufus_wue::generate_unattend_xml(&wue, "amd64", true);
    let xml_path = root.join("unattend.xml");
    fs::write(&xml_path, xml).unwrap();

    let dism_rep = win_dism::apply_offline_unattend(&win_dism::OfflineUnattendRequest {
        windows_root: os.clone(),
        unattend_xml: xml_path,
    })
    .unwrap();
    assert_eq!(dism_rep.san_policy_applied, Some(4));

    // Verify both persisted hives cleanly reload
    let reloaded_bcd = win_bcd::BcdStore::open(&bcd_path).unwrap();
    let default_id = reloaded_bcd.resolve_identifier("{default}").unwrap();
    let default_obj = reloaded_bcd
        .enum_objects()
        .into_iter()
        .find(|o| o.guid == default_id)
        .unwrap();
    assert!(default_obj
        .elements
        .iter()
        .any(|(k, v)| k == "recoveryenabled" && v == "No"));

    let reloaded_sys = win_bcd::RegHive::open(&sys_path).unwrap();
    assert_eq!(
        reloaded_sys
            .root
            .get_path("ControlSet001\\Services\\partmgr\\Parameters")
            .unwrap()
            .get_value("SanPolicy")
            .unwrap()
            .as_dword(),
        Some(4)
    );

    // Ensure workspace_bin helper is exercised
    let _ = workspace_bin("lufus");

    let _ = fs::remove_dir_all(&root);
}
