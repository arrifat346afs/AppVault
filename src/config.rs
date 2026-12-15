use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{env, fs, path::PathBuf};

pub fn home() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}
pub fn data_home() -> PathBuf {
    xdg("XDG_DATA_HOME", home().join(".local/share"))
}
pub fn cache_home() -> PathBuf {
    xdg("XDG_CACHE_HOME", home().join(".cache"))
}
fn xdg(key: &str, fallback: PathBuf) -> PathBuf {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or(fallback)
}
pub fn config_path() -> PathBuf {
    xdg("XDG_CONFIG_HOME", home().join(".config")).join("appvault/config.json")
}
pub fn state_dir() -> PathBuf {
    data_home().join("appvault")
}
pub fn cache_dir() -> PathBuf {
    cache_home().join("appvault")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub directory: PathBuf,
    pub auto_integrate: bool,
    pub auto_discover: bool,
    pub monitor: bool,
    pub auto_check: bool,
    pub check_interval_hours: u32,
    pub prerelease: bool,
    pub backup_retention: usize,
    pub icon_size: f32,
    pub grid: bool,
    pub theme: String,
    pub animations: bool,
    pub download_concurrency: usize,
    pub auto_install: bool,
    pub self_install_prompt_dismissed: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            directory: home().join("Applications"),
            auto_integrate: true,
            auto_discover: true,
            monitor: true,
            auto_check: true,
            check_interval_hours: 24,
            prerelease: false,
            backup_retention: 2,
            icon_size: 48.,
            grid: true,
            theme: "system".into(),
            animations: true,
            download_concurrency: 2,
            auto_install: false,
            self_install_prompt_dismissed: false,
        }
    }
}
impl Config {
    pub fn load() -> Result<Self> {
        let p = config_path();
        if !p.exists() {
            return Ok(Self::default());
        }
        let c: Self = serde_json::from_slice(&fs::read(p)?)
            .context("Invalid settings; original settings were retained")?;
        c.validate()?;
        Ok(c)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.directory.is_absolute(),
            "Application directory must be absolute"
        );
        ensure!(
            (1..=8).contains(&self.download_concurrency),
            "Download concurrency must be 1–8"
        );
        ensure!(
            (1..=8760).contains(&self.check_interval_hours),
            "Check interval must be 1–8760 hours"
        );
        ensure!(
            (1..=20).contains(&self.backup_retention),
            "Keep at least one backup (maximum 20)"
        );
        ensure!(
            (24. ..=96.).contains(&self.icon_size),
            "Icon size must be 24–96"
        );
        Ok(())
    }
    pub fn save(&self) -> Result<()> {
        self.validate()?;
        crate::storage::atomic_json(&config_path(), self)
    }
}
