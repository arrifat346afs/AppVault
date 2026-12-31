use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum UpdateState {
    UpToDate,
    Available,
    Checking,
    #[default]
    NotConfigured,
    NeedsConfirmation,
    UnknownVersion,
    Failed,
    RateLimited,
    NeedsAssetSelection,
}
impl UpdateState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::UpToDate => "Up to date",
            Self::Available => "Update available",
            Self::Checking => "Checking for updates",
            Self::NotConfigured => "Update source not configured",
            Self::NeedsConfirmation => "Update source requires confirmation",
            Self::UnknownVersion => "Version comparison unavailable",
            Self::Failed => "Update check failed",
            Self::RateLimited => "Update checks paused (rate limited)",
            Self::NeedsAssetSelection => "Choose a release file",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum SourceKind {
    GitHub,
    GitLab,
    Zsync,
    Direct,
    AppStream,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateSource {
    pub kind: SourceKind,
    /// Repository URL, zsync control URL, direct asset URL, or AppStream XML URL.
    pub url: String,
    pub verified: bool,
    pub asset_pattern: String,
    pub version: Option<String>,
    pub checksum: Option<String>,
    #[serde(default)]
    pub release_tag: Option<String>,
    #[serde(default)]
    pub signing_fingerprint: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReleasePart {
    pub url: String,
    pub asset_name: String,
    pub size: Option<u64>,
    /// SHA-256 of this part, when published separately by the release host.
    pub checksum: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AssetChoice {
    pub name: String,
    pub pattern: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetHint {
    pub source_kind: SourceKind,
    pub source_url: String,
    pub family: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub notes_url: Option<String>,
    pub checksum: Option<String>,
    pub checksum_kind: Option<String>,
    pub size: Option<u64>,
    pub asset_name: String,
    #[serde(default)]
    pub signature_url: Option<String>,
    #[serde(default)]
    pub parts: Vec<ReleasePart>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Metadata {
    pub name: String,
    #[serde(default)]
    pub name_from_filename: bool,
    pub description: Option<String>,
    pub version: Option<String>,
    #[serde(default)]
    pub version_from_filename: bool,
    pub developer: Option<String>,
    pub categories: Vec<String>,
    pub mime_types: Vec<String>,
    pub architecture: String,
    pub website: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
    pub update_info: Option<String>,
    pub icon: Option<PathBuf>,
    pub embedded_desktop: Option<String>,
    pub format: u8,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AppRecord {
    pub id: String,
    pub path: PathBuf,
    pub size: u64,
    pub modified_ns: u128,
    pub device: u64,
    pub inode: u64,
    pub metadata: Metadata,
    pub desktop_entries: Vec<PathBuf>,
    #[serde(default)]
    pub managed_desktop_entries: Vec<PathBuf>,
    #[serde(default)]
    pub executable: bool,
    pub source: Option<UpdateSource>,
    pub update_state: UpdateState,
    pub release: Option<Release>,
    pub checked_at: Option<u64>,
    #[serde(default)]
    pub retry_after: Option<u64>,
    #[serde(default)]
    pub retry_host: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub asset_choices: Vec<AssetChoice>,
    #[serde(default)]
    pub asset_hint: Option<AssetHint>,
}
impl AppRecord {
    pub fn integrated(&self) -> bool {
        !self.desktop_entries.is_empty()
    }
}
