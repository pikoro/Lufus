//! Windows Boot Configuration Data (BCD) store model built on `win_bcd::regf::RegHive`.
//!
//! Creates spec-compliant UEFI & BIOS BCD stores and supports `bcdedit`-style queries
//! and mutations (`/enum`, `/set {default} recoveryenabled no`, `/deletevalue`, etc.).

use crate::regf::{RegHive, RegValue};
use lufus_core::{LufusError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use uuid::Uuid;

/// Well-known Windows BCD object GUIDs.
pub mod well_known {
    pub const BOOTMGR: &str = "{9dea862c-5cdd-4e70-acc1-f32b344d4795}";
    pub const MEMDIAG: &str = "{b2721d73-1db4-4c62-bf78-c548a880142d}";
    pub const GLOBAL_SETTINGS: &str = "{7ea2e1ac-2e61-4728-aaa3-896d9d0a9f0e}";
    pub const BOOTLOADER_SETTINGS: &str = "{6efb52bf-1766-41db-a6b3-0ee5eff72bd7}";
    pub const EMS_SETTINGS: &str = "{0ce4991b-e6b3-4b16-b23c-5e0d9250e5d9}";
    pub const DBG_SETTINGS: &str = "{4636856e-540f-4170-a130-a84776f4c654}";
    pub const BAD_MEMORY: &str = "{5189b25c-5558-4bf2-bca4-289b11bd29e2}";
}

/// Well-known BCD object `Description\Type` values.
pub mod obj_type {
    pub const BOOTMGR: u32 = 0x1010_0002;
    pub const OS_LOADER: u32 = 0x1020_0003;
    pub const MEMDIAG: u32 = 0x1020_0005;
    pub const INHERIT_GLOBAL: u32 = 0x2010_0000;
    pub const INHERIT_OS_LOADER: u32 = 0x2020_0003;
}

/// Well-known BCD element IDs (8-char lowercase hex subkey names under `Objects\{GUID}\Elements`).
pub mod elem {
    pub const LIBRARY_APP_DEVICE: &str = "11000001";
    pub const LIBRARY_APP_PATH: &str = "12000002";
    pub const LIBRARY_DESCRIPTION: &str = "12000004";
    pub const LIBRARY_PREFERRED_LOCALE: &str = "12000005";
    pub const LIBRARY_INHERITED_OBJECTS: &str = "14000006";
    pub const LIBRARY_AUTO_RECOVERY_ENABLED: &str = "16000009";
    pub const OSLOADER_OS_DEVICE: &str = "21000001";
    pub const OSLOADER_SYSTEM_ROOT: &str = "22000002";
    pub const BOOTMGR_DEFAULT_OBJECT: &str = "23000003";
    pub const BOOTMGR_DISPLAY_ORDER: &str = "24000001";
    pub const BOOTMGR_TIMEOUT: &str = "25000004";
    pub const OSLOADER_DETECT_HAL: &str = "26000010";
    pub const OSLOADER_WINPE_MODE: &str = "26000022";
}

/// Partition locator encoded into BCD device elements (`11000001` / `21000001`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BcdPartitionLocator {
    Gpt {
        disk_guid: Uuid,
        partition_guid: Uuid,
    },
    Mbr {
        disk_signature: u32,
        partition_offset_bytes: u64,
    },
    /// Boot-relative device (Type 5 — used for `{bootmgr}` when booting from the same ESP).
    BootDevice,
}

impl BcdPartitionLocator {
    /// Serialize to Microsoft's 88-byte BCD device element binary blob.
    pub fn to_bcd_bytes(&self) -> Vec<u8> {
        let mut b = vec![0u8; 88];
        match *self {
            BcdPartitionLocator::BootDevice => {
                b[16..20].copy_from_slice(&5u32.to_le_bytes()); // DeviceType = BootDevice
                b[24..28].copy_from_slice(&72u32.to_le_bytes());
            }
            BcdPartitionLocator::Gpt {
                disk_guid,
                partition_guid,
            } => {
                b[16..20].copy_from_slice(&2u32.to_le_bytes()); // DeviceType = Partition
                b[24..28].copy_from_slice(&72u32.to_le_bytes());
                b[32..48].copy_from_slice(&uuid_to_mixed_endian(partition_guid));
                b[52..56].copy_from_slice(&0u32.to_le_bytes()); // PartitionType = GPT
                b[56..72].copy_from_slice(&uuid_to_mixed_endian(disk_guid));
            }
            BcdPartitionLocator::Mbr {
                disk_signature,
                partition_offset_bytes,
            } => {
                b[16..20].copy_from_slice(&2u32.to_le_bytes()); // DeviceType = Partition
                b[24..28].copy_from_slice(&72u32.to_le_bytes());
                b[32..40].copy_from_slice(&partition_offset_bytes.to_le_bytes());
                b[52..56].copy_from_slice(&1u32.to_le_bytes()); // PartitionType = MBR
                b[56..60].copy_from_slice(&disk_signature.to_le_bytes());
            }
        }
        b
    }
}

fn uuid_to_mixed_endian(u: Uuid) -> [u8; 16] {
    let (d1, d2, d3, d4) = u.as_fields();
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    out[8..16].copy_from_slice(d4);
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BcdObjectSummary {
    pub guid: String,
    pub object_type: u32,
    pub elements: Vec<(String, String)>,
}

/// High-level wrapper around a Windows BCD `RegHive`.
#[derive(Debug, Clone)]
pub struct BcdStore {
    pub hive: RegHive,
}

impl BcdStore {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            hive: RegHive::open(path)?,
        })
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        self.hive.save(path)
    }

    /// Build a complete, bootable Windows BCD store from scratch (for `bcdboot`).
    pub fn create_for_windows(
        uefi: bool,
        boot_device: BcdPartitionLocator,
        os_device: BcdPartitionLocator,
        description: &str,
        locale: &str,
    ) -> Self {
        let mut hive = RegHive::new("BCD00000000");

        let desc = hive.root.ensure_path("Description");
        desc.set_value("KeyName", RegValue::sz("BCD00000000"));
        desc.set_value("System", RegValue::dword(1));
        desc.set_value("TreatAsSystem", RegValue::dword(1));

        let os_guid = format!("{{{}}}", Uuid::new_v4());

        // 1. {bootmgr}
        {
            let bm = hive
                .root
                .ensure_path(&format!("Objects\\{}", well_known::BOOTMGR));
            bm.ensure_path("Description")
                .set_value("Type", RegValue::dword(obj_type::BOOTMGR));
            bm.ensure_path(&format!("Elements\\{}", elem::LIBRARY_APP_DEVICE))
                .set_value("Element", RegValue::binary(boot_device.to_bcd_bytes()));
            let bm_path = if uefi {
                "\\EFI\\Microsoft\\Boot\\bootmgfw.efi"
            } else {
                "\\bootmgr"
            };
            bm.ensure_path(&format!("Elements\\{}", elem::LIBRARY_APP_PATH))
                .set_value("Element", RegValue::sz(bm_path));
            bm.ensure_path(&format!("Elements\\{}", elem::LIBRARY_DESCRIPTION))
                .set_value("Element", RegValue::sz("Windows Boot Manager"));
            bm.ensure_path(&format!("Elements\\{}", elem::LIBRARY_PREFERRED_LOCALE))
                .set_value("Element", RegValue::sz(locale));
            bm.ensure_path(&format!("Elements\\{}", elem::LIBRARY_INHERITED_OBJECTS))
                .set_value("Element", RegValue::multi_sz(&[well_known::GLOBAL_SETTINGS]));
            bm.ensure_path(&format!("Elements\\{}", elem::BOOTMGR_DEFAULT_OBJECT))
                .set_value("Element", RegValue::sz(&os_guid));
            bm.ensure_path(&format!("Elements\\{}", elem::BOOTMGR_DISPLAY_ORDER))
                .set_value("Element", RegValue::multi_sz(&[&os_guid]));
            bm.ensure_path(&format!("Elements\\{}", elem::BOOTMGR_TIMEOUT))
                .set_value("Element", RegValue::binary(30u64.to_le_bytes().to_vec()));
        }

        // 2. Default Windows OS Loader ({default})
        {
            let os = hive.root.ensure_path(&format!("Objects\\{os_guid}"));
            os.ensure_path("Description")
                .set_value("Type", RegValue::dword(obj_type::OS_LOADER));
            os.ensure_path(&format!("Elements\\{}", elem::LIBRARY_APP_DEVICE))
                .set_value("Element", RegValue::binary(os_device.to_bcd_bytes()));
            let winload = if uefi {
                "\\Windows\\system32\\winload.efi"
            } else {
                "\\Windows\\system32\\winload.exe"
            };
            os.ensure_path(&format!("Elements\\{}", elem::LIBRARY_APP_PATH))
                .set_value("Element", RegValue::sz(winload));
            os.ensure_path(&format!("Elements\\{}", elem::LIBRARY_DESCRIPTION))
                .set_value("Element", RegValue::sz(description));
            os.ensure_path(&format!("Elements\\{}", elem::LIBRARY_PREFERRED_LOCALE))
                .set_value("Element", RegValue::sz(locale));
            os.ensure_path(&format!("Elements\\{}", elem::LIBRARY_INHERITED_OBJECTS))
                .set_value(
                    "Element",
                    RegValue::multi_sz(&[well_known::BOOTLOADER_SETTINGS]),
                );
            os.ensure_path(&format!("Elements\\{}", elem::LIBRARY_AUTO_RECOVERY_ENABLED))
                .set_value("Element", RegValue::binary(vec![1]));
            os.ensure_path(&format!("Elements\\{}", elem::OSLOADER_OS_DEVICE))
                .set_value("Element", RegValue::binary(os_device.to_bcd_bytes()));
            os.ensure_path(&format!("Elements\\{}", elem::OSLOADER_SYSTEM_ROOT))
                .set_value("Element", RegValue::sz("\\Windows"));
        }

        // 3. Standard Inherit Settings Objects ({globalsettings}, {bootloadersettings}, etc.)
        for (guid, otype) in [
            (well_known::GLOBAL_SETTINGS, obj_type::INHERIT_GLOBAL),
            (well_known::BOOTLOADER_SETTINGS, obj_type::INHERIT_OS_LOADER),
            (well_known::EMS_SETTINGS, obj_type::INHERIT_GLOBAL),
            (well_known::DBG_SETTINGS, obj_type::INHERIT_GLOBAL),
            (well_known::BAD_MEMORY, obj_type::INHERIT_GLOBAL),
        ] {
            let obj = hive.root.ensure_path(&format!("Objects\\{guid}"));
            obj.ensure_path("Description")
                .set_value("Type", RegValue::dword(otype));
            obj.ensure_path("Elements");
        }

        Self { hive }
    }

    /// Resolve a `bcdedit` object alias (`{bootmgr}`, `{default}`, `{memdiag}`, etc.) or literal GUID.
    pub fn resolve_identifier(&self, id: &str) -> Result<String> {
        let lower = id.trim().to_ascii_lowercase();
        match lower.as_str() {
            "{bootmgr}" => Ok(well_known::BOOTMGR.to_string()),
            "{memdiag}" => Ok(well_known::MEMDIAG.to_string()),
            "{globalsettings}" => Ok(well_known::GLOBAL_SETTINGS.to_string()),
            "{bootloadersettings}" => Ok(well_known::BOOTLOADER_SETTINGS.to_string()),
            "{emssettings}" => Ok(well_known::EMS_SETTINGS.to_string()),
            "{dbgsettings}" => Ok(well_known::DBG_SETTINGS.to_string()),
            "{badmemory}" => Ok(well_known::BAD_MEMORY.to_string()),
            "{default}" | "{current}" => {
                let bm_default = self
                    .hive
                    .root
                    .get_path(&format!(
                        "Objects\\{}\\Elements\\{}",
                        well_known::BOOTMGR,
                        elem::BOOTMGR_DEFAULT_OBJECT
                    ))
                    .and_then(|k| k.get_value("Element"))
                    .and_then(RegValue::as_sz)
                    .ok_or_else(|| {
                        LufusError::InvalidArgument(
                            "BCD store has no {default} object configured in {bootmgr}".into(),
                        )
                    })?;
                Ok(bm_default)
            }
            _ => Ok(id.trim().to_string()),
        }
    }

    /// Set a named `bcdedit` datatype on an object (e.g. `set("{default}", "recoveryenabled", "no")`).
    pub fn set_element_by_name(&mut self, id: &str, datatype: &str, value: &str) -> Result<()> {
        let guid = self.resolve_identifier(id)?;
        let (elem_id, reg_val) = encode_bcdedit_element(datatype, value)?;
        let obj = self
            .hive
            .root
            .get_path_mut(&format!("Objects\\{guid}"))
            .ok_or_else(|| {
                LufusError::InvalidArgument(format!("BCD object '{guid}' does not exist"))
            })?;
        obj.ensure_path(&format!("Elements\\{elem_id}"))
            .set_value("Element", reg_val);
        Ok(())
    }

    /// Delete an element from a BCD object (`bcdedit /deletevalue`).
    pub fn delete_element_by_name(&mut self, id: &str, datatype: &str) -> Result<bool> {
        let guid = self.resolve_identifier(id)?;
        let elem_id = map_datatype_to_elem_id(datatype)?;
        let Some(elems) = self
            .hive
            .root
            .get_path_mut(&format!("Objects\\{guid}\\Elements"))
        else {
            return Ok(false);
        };
        let key = elems
            .subkeys
            .keys()
            .find(|k| k.eq_ignore_ascii_case(elem_id))
            .cloned();
        Ok(key.and_then(|k| elems.subkeys.remove(&k)).is_some())
    }

    /// Enumerate all objects and human-readable elements in the BCD store (`bcdedit /enum`).
    pub fn enum_objects(&self) -> Vec<BcdObjectSummary> {
        let mut out = Vec::new();
        let Some(objs) = self.hive.root.get_path("Objects") else {
            return out;
        };
        for (guid, obj) in &objs.subkeys {
            let object_type = obj
                .get_path("Description")
                .and_then(|d| d.get_value("Type"))
                .and_then(RegValue::as_dword)
                .unwrap_or(0);
            let mut elements = Vec::new();
            if let Some(el_root) = obj.get_path("Elements") {
                for (eid, ekey) in &el_root.subkeys {
                    if let Some(val) = ekey.get_value("Element") {
                        elements.push((
                            friendly_elem_name(eid).to_string(),
                            format_elem_value(eid, val),
                        ));
                    }
                }
            }
            out.push(BcdObjectSummary {
                guid: guid.clone(),
                object_type,
                elements,
            });
        }
        out
    }
}

fn map_datatype_to_elem_id(datatype: &str) -> Result<&'static str> {
    match datatype.to_ascii_lowercase().as_str() {
        "path" => Ok(elem::LIBRARY_APP_PATH),
        "description" => Ok(elem::LIBRARY_DESCRIPTION),
        "locale" => Ok(elem::LIBRARY_PREFERRED_LOCALE),
        "recoveryenabled" => Ok(elem::LIBRARY_AUTO_RECOVERY_ENABLED),
        "systemroot" => Ok(elem::OSLOADER_SYSTEM_ROOT),
        "default" => Ok(elem::BOOTMGR_DEFAULT_OBJECT),
        "timeout" => Ok(elem::BOOTMGR_TIMEOUT),
        "detecthal" => Ok(elem::OSLOADER_DETECT_HAL),
        "winpe" => Ok(elem::OSLOADER_WINPE_MODE),
        _ => Err(LufusError::Unsupported(format!(
            "unsupported bcdedit datatype '{datatype}'"
        ))),
    }
}

fn encode_bcdedit_element(datatype: &str, value: &str) -> Result<(&'static str, RegValue)> {
    let elem_id = map_datatype_to_elem_id(datatype)?;
    let val = match elem_id {
        elem::LIBRARY_AUTO_RECOVERY_ENABLED
        | elem::OSLOADER_DETECT_HAL
        | elem::OSLOADER_WINPE_MODE => {
            let b = parse_bool(value)?;
            RegValue::binary(vec![u8::from(b)])
        }
        elem::BOOTMGR_TIMEOUT => {
            let secs: u64 = value
                .parse()
                .map_err(|_| LufusError::InvalidArgument(format!("invalid integer '{value}'")))?;
            RegValue::binary(secs.to_le_bytes().to_vec())
        }
        _ => RegValue::sz(value),
    };
    Ok((elem_id, val))
}

fn parse_bool(s: &str) -> Result<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" | "on" | "1" => Ok(true),
        "no" | "false" | "off" | "0" => Ok(false),
        _ => Err(LufusError::InvalidArgument(format!(
            "invalid boolean value '{s}' (expected yes/no/true/false)"
        ))),
    }
}

fn friendly_elem_name(eid: &str) -> &str {
    match eid.to_ascii_lowercase().as_str() {
        elem::LIBRARY_APP_DEVICE => "device",
        elem::LIBRARY_APP_PATH => "path",
        elem::LIBRARY_DESCRIPTION => "description",
        elem::LIBRARY_PREFERRED_LOCALE => "locale",
        elem::LIBRARY_INHERITED_OBJECTS => "inherit",
        elem::LIBRARY_AUTO_RECOVERY_ENABLED => "recoveryenabled",
        elem::OSLOADER_OS_DEVICE => "osdevice",
        elem::OSLOADER_SYSTEM_ROOT => "systemroot",
        elem::BOOTMGR_DEFAULT_OBJECT => "default",
        elem::BOOTMGR_DISPLAY_ORDER => "displayorder",
        elem::BOOTMGR_TIMEOUT => "timeout",
        elem::OSLOADER_DETECT_HAL => "detecthal",
        elem::OSLOADER_WINPE_MODE => "winpe",
        _ => eid,
    }
}

fn format_elem_value(eid: &str, val: &RegValue) -> String {
    match eid.to_ascii_lowercase().as_str() {
        elem::LIBRARY_AUTO_RECOVERY_ENABLED
        | elem::OSLOADER_DETECT_HAL
        | elem::OSLOADER_WINPE_MODE => {
            if val.data.first().copied().unwrap_or(0) != 0 {
                "Yes".into()
            } else {
                "No".into()
            }
        }
        elem::BOOTMGR_TIMEOUT if val.data.len() >= 8 => {
            let n = u64::from_le_bytes(val.data[0..8].try_into().unwrap());
            n.to_string()
        }
        elem::LIBRARY_APP_DEVICE | elem::OSLOADER_OS_DEVICE => {
            format!("partition ({}B binary locator)", val.data.len())
        }
        elem::LIBRARY_INHERITED_OBJECTS | elem::BOOTMGR_DISPLAY_ORDER => {
            val.as_multi_sz().join(", ")
        }
        _ => val.as_sz().unwrap_or_else(|| format!("{:?}", val.data)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_uefi_bcd_and_disables_recoveryenabled_like_rufus_wtg() {
        let mut store = BcdStore::create_for_windows(
            true,
            BcdPartitionLocator::BootDevice,
            BcdPartitionLocator::Gpt {
                disk_guid: Uuid::new_v4(),
                partition_guid: Uuid::new_v4(),
            },
            "Windows 11 To Go",
            "en-US",
        );

        // Exact Rufus WTG command: `bcdedit /set {default} recoveryenabled no`
        store
            .set_element_by_name("{default}", "recoveryenabled", "no")
            .unwrap();

        let bytes = store.hive.to_bytes();
        let reloaded = BcdStore {
            hive: RegHive::from_bytes(&bytes).unwrap(),
        };
        let default_guid = reloaded.resolve_identifier("{default}").unwrap();
        let summary = reloaded
            .enum_objects()
            .into_iter()
            .find(|o| o.guid == default_guid)
            .unwrap();
        assert!(summary
            .elements
            .iter()
            .any(|(k, v)| k == "recoveryenabled" && v == "No"));
        assert!(summary
            .elements
            .iter()
            .any(|(k, v)| k == "path" && v == "\\Windows\\system32\\winload.efi"));
    }
}
