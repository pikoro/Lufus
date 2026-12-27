use crate::{LufusError, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Application settings persisted to `$XDG_CONFIG_HOME/lufus/config.toml`
/// or `./lufus.toml` when running in portable mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub check_for_updates: bool,
    pub update_check_interval_days: u32,
    pub enable_usb_hdds: bool,
    pub enable_non_usb_removable: bool,
    pub expert_mode: bool,
    pub preserve_timestamps: bool,
    pub use_iec_units: bool,
    pub locale: Option<String>,
    pub ignored_usb_ids: Vec<String>,
    pub ignored_disk_guids: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
            update_check_interval_days: 7,
            enable_usb_hdds: false,
            enable_non_usb_removable: false,
            expert_mode: false,
            preserve_timestamps: false,
            use_iec_units: false,
            locale: None,
            ignored_usb_ids: Vec::new(),
            ignored_disk_guids: Vec::new(),
        }
    }
}

impl Settings {
    /// Resolve config file path: portable `./lufus.toml` next to the binary takes precedence
    /// over `$XDG_CONFIG_HOME/lufus/config.toml`.
    pub fn resolve_path() -> Result<PathBuf> {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let portable = dir.join("lufus.toml");
                if portable.exists() {
                    return Ok(portable);
                }
            }
        }
        let dirs = ProjectDirs::from("org", "lufus", "lufus")
            .ok_or_else(|| LufusError::Config("cannot determine XDG config directory".into()))?;
        Ok(dirs.config_dir().join("config.toml"))
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        toml::from_str(&raw).map_err(|e| LufusError::Config(e.to_string()))
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let raw = toml::to_string_pretty(self).map_err(|e| LufusError::Config(e.to_string()))?;
        std::fs::write(path, raw)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_default_settings() {
        let s = Settings::default();
        let encoded = toml::to_string_pretty(&s).unwrap();
        let decoded: Settings = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.update_check_interval_days, 7);
        assert!(!decoded.enable_usb_hdds);
    }
}
