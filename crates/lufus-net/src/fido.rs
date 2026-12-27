//! Native Rust ISO Catalog (replaces Rufus's `Fido.ps1` PowerShell script + Named Pipe).
//!
//! Covers Windows 10/11 (official Microsoft download portal), major Linux distributions
//! (direct official HTTPS ISO links), and UEFI Shell.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogCategory {
    Windows,
    Linux,
    UefiTools,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogArch {
    X64,
    Arm64,
    X86,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsoCatalogEntry {
    pub category: CatalogCategory,
    pub product: String,
    pub release: String,
    pub edition: String,
    pub language: String,
    pub arch: CatalogArch,
    /// Direct HTTPS ISO download URL (if directly downloadable without browser captcha/session).
    pub download_url: Option<String>,
    /// Official web portal URL when a browser session is required (e.g. Microsoft Windows ISOs).
    pub portal_url: Option<String>,
    /// Suggested filename when saving the downloaded ISO.
    pub suggested_filename: String,
}

/// Built-in catalog of official Windows, Linux, and UEFI Shell ISO releases.
pub fn default_catalog_families() -> Vec<IsoCatalogEntry> {
    vec![
        // --- Windows ---
        IsoCatalogEntry {
            category: CatalogCategory::Windows,
            product: "Windows 11".into(),
            release: "24H2".into(),
            edition: "Home / Pro / Edu (Multi-edition)".into(),
            language: "Any (Microsoft Portal)".into(),
            arch: CatalogArch::X64,
            download_url: None,
            portal_url: Some("https://www.microsoft.com/software-download/windows11".into()),
            suggested_filename: "Win11_24H2_x64.iso".into(),
        },
        IsoCatalogEntry {
            category: CatalogCategory::Windows,
            product: "Windows 11".into(),
            release: "24H2".into(),
            edition: "Home / Pro / Edu (ARM64)".into(),
            language: "Any (Microsoft Portal)".into(),
            arch: CatalogArch::Arm64,
            download_url: None,
            portal_url: Some("https://www.microsoft.com/software-download/windows11arm64".into()),
            suggested_filename: "Win11_24H2_Arm64.iso".into(),
        },
        IsoCatalogEntry {
            category: CatalogCategory::Windows,
            product: "Windows 10".into(),
            release: "22H2".into(),
            edition: "Home / Pro / Edu".into(),
            language: "Any (Microsoft Portal)".into(),
            arch: CatalogArch::X64,
            download_url: None,
            portal_url: Some("https://www.microsoft.com/software-download/windows10ISO".into()),
            suggested_filename: "Win10_22H2_x64.iso".into(),
        },
        // --- Linux ---
        IsoCatalogEntry {
            category: CatalogCategory::Linux,
            product: "Ubuntu".into(),
            release: "24.04.2 LTS".into(),
            edition: "Desktop".into(),
            language: "Multilingual".into(),
            arch: CatalogArch::X64,
            download_url: Some(
                "https://releases.ubuntu.com/24.04.2/ubuntu-24.04.2-desktop-amd64.iso".into(),
            ),
            portal_url: Some("https://ubuntu.com/download/desktop".into()),
            suggested_filename: "ubuntu-24.04.2-desktop-amd64.iso".into(),
        },
        IsoCatalogEntry {
            category: CatalogCategory::Linux,
            product: "Kubuntu".into(),
            release: "24.04.2 LTS".into(),
            edition: "Desktop (KDE Plasma)".into(),
            language: "Multilingual".into(),
            arch: CatalogArch::X64,
            download_url: Some(
                "https://cdimage.ubuntu.com/kubuntu/releases/24.04.2/release/kubuntu-24.04.2-desktop-amd64.iso".into(),
            ),
            portal_url: Some("https://kubuntu.org/getkubuntu/".into()),
            suggested_filename: "kubuntu-24.04.2-desktop-amd64.iso".into(),
        },
        IsoCatalogEntry {
            category: CatalogCategory::Linux,
            product: "Debian".into(),
            release: "12.9.0".into(),
            edition: "Netinst".into(),
            language: "Multilingual".into(),
            arch: CatalogArch::X64,
            download_url: Some(
                "https://cdimage.debian.org/debian-cd/current/amd64/iso-cd/debian-12.9.0-amd64-netinst.iso".into(),
            ),
            portal_url: Some("https://www.debian.org/distrib/".into()),
            suggested_filename: "debian-12.9.0-amd64-netinst.iso".into(),
        },
        IsoCatalogEntry {
            category: CatalogCategory::Linux,
            product: "Arch Linux".into(),
            release: "Latest".into(),
            edition: "Standard Live ISO".into(),
            language: "English".into(),
            arch: CatalogArch::X64,
            download_url: Some(
                "https://geo.mirror.pkgbuild.com/iso/latest/archlinux-x86_64.iso".into(),
            ),
            portal_url: Some("https://archlinux.org/download/".into()),
            suggested_filename: "archlinux-x86_64.iso".into(),
        },
        IsoCatalogEntry {
            category: CatalogCategory::Linux,
            product: "Fedora".into(),
            release: "41".into(),
            edition: "Workstation Live".into(),
            language: "Multilingual".into(),
            arch: CatalogArch::X64,
            download_url: Some(
                "https://download.fedoraproject.org/pub/fedora/linux/releases/41/Workstation/x86_64/iso/Fedora-Workstation-Live-x86_64-41-1.4.iso".into(),
            ),
            portal_url: Some("https://fedoraproject.org/workstation/download".into()),
            suggested_filename: "Fedora-Workstation-Live-x86_64-41-1.4.iso".into(),
        },
        // --- UEFI Tools ---
        IsoCatalogEntry {
            category: CatalogCategory::UefiTools,
            product: "UEFI Shell".into(),
            release: "Latest".into(),
            edition: "EDK2 Standard".into(),
            language: "Universal".into(),
            arch: CatalogArch::X64,
            download_url: Some(
                "https://github.com/pbatard/UEFI-Shell/releases/latest/download/UEFI-Shell-2.2-24H2-RELEASE.iso"
                    .into(),
            ),
            portal_url: Some("https://github.com/pbatard/UEFI-Shell/releases".into()),
            suggested_filename: "UEFI-Shell-x64.iso".into(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_catalog_contains_windows_linux_and_uefi_shell() {
        let items = default_catalog_families();
        assert!(items.iter().any(|i| i.category == CatalogCategory::Windows));
        assert!(items
            .iter()
            .any(|i| i.category == CatalogCategory::Linux && i.download_url.is_some()));
        assert!(items
            .iter()
            .any(|i| i.category == CatalogCategory::UefiTools && i.download_url.is_some()));
    }
}
