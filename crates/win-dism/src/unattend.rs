//! Offline `unattend.xml` (`offlineServicing` pass) applier — native Linux replacement for
//! `dism.exe /Image:<root> /Apply-Unattend:<xml>`.

use lufus_core::{LufusError, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use win_bcd::{RegHive, RegValue};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineUnattendRequest {
    pub windows_root: PathBuf,
    pub unattend_xml: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineServicingReport {
    pub san_policy_applied: Option<u32>,
    pub sku_policy_required_applied: bool,
    pub panther_unattend_path: Option<PathBuf>,
}

/// Parse `<SanPolicy>` and `<SkuPolicyRequired>` from `unattend.xml`, patch the offline
/// `Windows/System32/config/SYSTEM` registry hive directly using `win_bcd::RegHive`,
/// and copy `unattend.xml` to `Windows/Panther/unattend.xml`.
pub fn apply_offline_unattend(req: &OfflineUnattendRequest) -> Result<OfflineServicingReport> {
    let xml = fs::read_to_string(&req.unattend_xml)?;
    let mut report = OfflineServicingReport::default();

    let san_policy = extract_xml_u32(&xml, "SanPolicy");
    let sku_policy = extract_xml_u32(&xml, "SkuPolicyRequired").is_some_and(|v| v != 0);

    if san_policy.is_some() || sku_policy {
        let system_hive_path = find_system_hive(&req.windows_root).ok_or_else(|| {
            LufusError::InvalidArgument(format!(
                "offline SYSTEM registry hive not found under {}",
                req.windows_root.display()
            ))
        })?;

        let mut hive = RegHive::open(&system_hive_path)?;

        // Determine active ControlSet (usually ControlSet001)
        let control_set = hive
            .root
            .get_path("Select")
            .and_then(|s| s.get_value("Current"))
            .and_then(RegValue::as_dword)
            .map(|n| format!("ControlSet{n:03}"))
            .unwrap_or_else(|| "ControlSet001".into());

        if let Some(sp) = san_policy {
            hive.root
                .ensure_path(&format!("{control_set}\\Services\\partmgr\\Parameters"))
                .set_value("SanPolicy", RegValue::dword(sp));
            report.san_policy_applied = Some(sp);
        }

        if sku_policy {
            hive.root
                .ensure_path(&format!("{control_set}\\Control\\CI\\Policy"))
                .set_value("SkuPolicyRequired", RegValue::dword(1));
            report.sku_policy_required_applied = true;
        }

        hive.save(&system_hive_path)?;
    }

    // Stage unattend.xml into Windows/Panther/unattend.xml
    let panther_dir = req.windows_root.join("Windows/Panther");
    fs::create_dir_all(&panther_dir)?;
    let panther_dst = panther_dir.join("unattend.xml");
    if req.unattend_xml != panther_dst {
        fs::copy(&req.unattend_xml, &panther_dst)?;
    }
    report.panther_unattend_path = Some(panther_dst);

    Ok(report)
}

fn extract_xml_u32(xml: &str, tag: &str) -> Option<u32> {
    let re = Regex::new(&format!(r"<{tag}>\s*([0-9]+)\s*</{tag}>")).ok()?;
    re.captures(xml)?.get(1)?.as_str().parse().ok()
}

fn find_system_hive(windows_root: &Path) -> Option<PathBuf> {
    for rel in [
        "Windows/System32/config/SYSTEM",
        "Windows/System32/config/system",
        "WINDOWS/system32/config/SYSTEM",
    ] {
        let p = windows_root.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_san_policy_4_to_offline_system_hive() {
        let pid = std::process::id();
        let root = std::env::temp_dir().join(format!("lufus_dism_test_{pid}"));
        let _ = fs::remove_dir_all(&root);
        let cfg_dir = root.join("Windows/System32/config");
        fs::create_dir_all(&cfg_dir).unwrap();

        // Create a minimal offline SYSTEM hive
        let mut sys = RegHive::new("SYSTEM");
        sys.root
            .ensure_path("Select")
            .set_value("Current", RegValue::dword(1));
        let sys_path = cfg_dir.join("SYSTEM");
        sys.save(&sys_path).unwrap();

        let xml_path = root.join("unattend.xml");
        fs::write(
            &xml_path,
            r#"<unattend><settings pass="offlineServicing"><SanPolicy>4</SanPolicy></settings></unattend>"#,
        )
        .unwrap();

        let rep = apply_offline_unattend(&OfflineUnattendRequest {
            windows_root: root.clone(),
            unattend_xml: xml_path,
        })
        .unwrap();

        assert_eq!(rep.san_policy_applied, Some(4));
        assert!(root.join("Windows/Panther/unattend.xml").is_file());

        let reloaded = RegHive::open(&sys_path).unwrap();
        assert_eq!(
            reloaded
                .root
                .get_path("ControlSet001\\Services\\partmgr\\Parameters")
                .unwrap()
                .get_value("SanPolicy")
                .unwrap()
                .as_dword(),
            Some(4)
        );

        let _ = fs::remove_dir_all(&root);
    }
}
