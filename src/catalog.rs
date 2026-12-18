//! Bounded, cached access to the community AppImage catalog. Never execute its content.
use crate::model::{AppRecord, SourceKind, UpdateSource};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub const HOME: &str = "https://appimage.github.io/";
pub const FEED: &str = "https://appimage.github.io/feed.json";
const ICON_BASE: &str = "https://appimage.github.io/database/";
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_AGE: u64 = 24 * 3600;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub categories: Vec<String>,
    pub author: String,
    pub license: Option<String>,
    pub page: String,
    pub icon: Option<String>,
    #[serde(default)]
    pub screenshots: Vec<String>,
    pub source: Option<UpdateSource>,
    #[serde(skip)]
    search: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Catalog {
    pub schema: u32,
    pub fetched_at: u64,
    pub entries: Vec<Entry>,
    pub warning: Option<String>,
    #[serde(skip)]
    source_index: HashMap<String, Vec<usize>>,
}
impl Catalog {
    pub fn categories(&self) -> Vec<String> {
        self.entries
            .iter()
            .flat_map(|e| e.categories.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    fn reindex(&mut self) {
        self.source_index.clear();
        for (index, entry) in self.entries.iter_mut().enumerate() {
            // Repair catalog caches created before relative icons used /database/.
            entry.icon = entry.icon.as_deref().and_then(|url| icon_url(url).ok());
            entry.screenshots = entry
                .screenshots
                .iter()
                .take(4)
                .filter_map(|url| icon_url(url).ok())
                .collect();
            entry.search = format!(
                "{} {} {} {}",
                entry.name,
                entry.description,
                entry.author,
                entry.source.as_ref().map_or("", |s| s.url.as_str())
            )
            .to_lowercase();
            if let Some(source) = &entry.source {
                self.source_index
                    .entry(source_key(source))
                    .or_default()
                    .push(index);
            }
        }
    }
    pub fn matching(&self, query: &str, category: &str) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.search.contains(&query)
                    && (category.is_empty() || e.categories.iter().any(|c| c == category))
            })
            .map(|(index, _)| index)
            .collect()
    }
    pub fn installed_ids(&self, apps: &[AppRecord]) -> HashSet<String> {
        let mut installed = HashSet::new();
        for app in apps {
            let mut sources = app.source.iter().cloned().collect::<Vec<_>>();
            if let Some(repo) = &app.metadata.repository
                && let Ok(url) = crate::providers::github::repository_url(repo)
            {
                sources.push(source(SourceKind::GitHub, url.to_string()));
            }
            for source in sources {
                if let Some(indices) = self.source_index.get(&source_key(&source)) {
                    for index in indices {
                        let entry = &self.entries[*index];
                        if indices.len() == 1
                            || normalized_name(&entry.name) == normalized_name(&app.metadata.name)
                        {
                            installed.insert(entry.id.clone());
                        }
                    }
                }
            }
        }
        installed
    }
}
fn normalized_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn source_key(source: &UpdateSource) -> String {
    let url = if source.kind == SourceKind::GitHub {
        crate::providers::github::repository_url(&source.url)
            .map(|u| u.to_string().to_ascii_lowercase())
            .unwrap_or_default()
    } else {
        source.url.trim_end_matches('/').to_owned()
    };
    format!("{:?}:{url}", source.kind)
}
fn key(value: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(&Sha256::digest(value.as_bytes())[..16])
}
fn plain(value: &str, limit: usize) -> String {
    let html = scraper::Html::parse_fragment(value);
    html.root_element()
        .text()
        .flat_map(str::chars)
        .filter(|c| !c.is_control() || c.is_whitespace())
        .take(limit)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn source(kind: SourceKind, url: String) -> UpdateSource {
    UpdateSource {
        kind,
        url,
        verified: false,
        asset_pattern: String::new(),
        version: None,
        checksum: None,
        release_tag: None,
        signing_fingerprint: None,
    }
}
fn install_source(item: &serde_json::Value) -> Option<UpdateSource> {
    let links = item["links"].as_array()?;
    // Use explicit repository identity; never guess a repository from the application name.
    for link in links.iter().take(64).filter(|l| l["type"] == "GitHub") {
        if let Some(value) = link["url"].as_str().filter(|s| s.len() <= 2048) {
            let url = if value.contains("://") {
                value.into()
            } else {
                format!("https://github.com/{}", value.trim_matches('/'))
            };
            if let Ok(url) = crate::providers::github::repository_url(&url) {
                return Some(source(SourceKind::GitHub, url.to_string()));
            }
        }
    }
    for link in links.iter().take(64).filter(|l| l["type"] == "GitLab") {
        if let Some(value) = link["url"].as_str().filter(|s| s.len() <= 2048) {
            let url = if value.contains("://") {
                value.into()
            } else {
                format!("https://gitlab.com/{}", value.trim_matches('/'))
            };
            if let Ok(source) = crate::installer::normalize_source(source(SourceKind::GitLab, url))
            {
                return Some(source);
            }
        }
    }
    for link in links.iter().take(64).filter(|l| l["type"] == "Download") {
        if let Some(value) = link["url"].as_str().filter(|s| s.len() <= 2048)
            && let Ok(url) = crate::providers::https(value)
        {
            if let Ok(repo) = crate::providers::github::repository_url(value) {
                return Some(source(SourceKind::GitHub, repo.to_string()));
            }
            if url.host_str() == Some("github.com") {
                let parts = url.path_segments()?.collect::<Vec<_>>();
                if parts.len() >= 6
                    && parts[2] == "releases"
                    && parts[3] == "download"
                    && let Ok(repo) = crate::providers::github::repository_url(&format!(
                        "https://github.com/{}/{}",
                        parts[0], parts[1]
                    ))
                {
                    return Some(source(SourceKind::GitHub, repo.to_string()));
                }
            }
            // Browser landing pages need human review; direct endpoints are validated before installation.
            if url.path().contains("/releases/tag/")
                || url.path().trim_end_matches('/').ends_with("/releases")
                || url.path().contains("/releases/download/")
                    && !url.path().to_ascii_lowercase().ends_with(".appimage")
            {
                continue;
            }
            return Some(source(SourceKind::Direct, value.into()));
        }
    }
    None
}
pub fn icon_url(value: &str) -> Result<String> {
    ensure!(value.len() <= 2048, "Catalog icon URL is too long");
    let base = url::Url::parse(HOME)?;
    let mut url = if value.starts_with("database/") {
        base.join(value)?
    } else {
        url::Url::parse(ICON_BASE)?.join(value)?
    };
    crate::providers::https(url.as_str())?;
    ensure!(
        url.origin() == base.origin(),
        "Catalog icon must be hosted by the catalog"
    );
    // Old cached absolute URLs pointed at /App/icons/... instead of
    // /database/App/icons/.... Keep already-correct absolute URLs unchanged.
    if !url.path().starts_with("/database/") && url.path().contains("/icons/") {
        url.set_path(&format!("/database{}", url.path()));
    }
    Ok(url.to_string())
}
pub fn parse(data: &[u8], fetched_at: u64) -> Result<Catalog> {
    ensure!(data.len() <= MAX_BYTES, "Catalog exceeds size limit");
    let feed: serde_json::Value =
        serde_json::from_slice(data).context("Invalid AppImage catalog")?;
    ensure!(
        feed["version"] == 1 && feed["expired"] != true,
        "Unsupported or expired AppImage catalog"
    );
    let items = feed["items"]
        .as_array()
        .context("Catalog has no application list")?;
    ensure!(items.len() <= 20_000, "Catalog has too many entries");
    let mut entries = vec![];
    let mut seen = HashSet::new();
    let base = url::Url::parse(HOME)?;
    for item in items {
        let Some(raw_name) = item["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 256)
        else {
            continue;
        };
        if raw_name.chars().any(char::is_control) || !seen.insert(raw_name.to_ascii_lowercase()) {
            continue;
        }
        let mut page = base.clone();
        page.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid catalog URL"))?
            .clear()
            .push(raw_name);
        let description = item["description"]
            .as_str()
            .filter(|s| s.len() <= 32 * 1024)
            .map(|s| plain(s, 2048))
            .unwrap_or_default();
        let categories = item["categories"]
            .as_array()
            .into_iter()
            .flatten()
            .take(32)
            .filter_map(|v| v.as_str().filter(|s| s.len() <= 80).map(|s| plain(s, 80)))
            .filter(|s| !s.is_empty())
            .collect();
        let author = item["authors"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|a| a["name"].as_str())
            .filter(|s| s.len() <= 256)
            .map(|s| plain(s, 128))
            .unwrap_or_default();
        let license = item["license"]
            .as_str()
            .filter(|s| s.len() <= 256)
            .map(|s| plain(s, 128));
        let icon = item["icons"]
            .as_array()
            .into_iter()
            .flatten()
            .take(16)
            .find_map(|v| v.as_str().and_then(|s| icon_url(s).ok()));
        let name = plain(raw_name, 256).replace('_', " ").trim().to_owned();
        if name.is_empty() {
            continue;
        }
        entries.push(Entry {
            id: format!("store-{}", key(raw_name)),
            name,
            description,
            categories,
            author,
            license,
            page: page.to_string(),
            icon,
            screenshots: item["screenshots"]
                .as_array()
                .into_iter()
                .flatten()
                .take(4)
                .filter_map(|v| v.as_str().and_then(|s| icon_url(s).ok()))
                .collect(),
            source: install_source(item),
            search: String::new(),
        });
    }
    ensure!(
        !entries.is_empty(),
        "Catalog contains no readable applications"
    );
    entries.sort_by_key(|e| e.name.to_lowercase());
    let mut catalog = Catalog {
        schema: 2,
        fetched_at,
        entries,
        warning: None,
        source_index: HashMap::new(),
    };
    catalog.reindex();
    Ok(catalog)
}
pub fn cache_path() -> PathBuf {
    crate::config::cache_dir().join("store/catalog.json")
}
pub fn read_cache(path: &Path) -> Result<Option<Catalog>> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        file.metadata()?.len() <= MAX_BYTES as u64,
        "Catalog cache exceeds size limit"
    );
    let mut data = vec![];
    file.by_ref()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= MAX_BYTES, "Catalog cache exceeds size limit");
    let mut catalog: Catalog = serde_json::from_slice(&data)?;
    ensure!(
        matches!(catalog.schema, 1 | 2) && catalog.entries.len() <= 20_000,
        "Unsupported catalog cache"
    );
    if catalog.schema == 1 {
        catalog.fetched_at = 0; // Refresh old caches to obtain screenshot metadata.
    }
    catalog.reindex();
    Ok(Some(catalog))
}
pub async fn fetch(client: &reqwest::Client) -> Result<Catalog> {
    let data = crate::providers::bytes(client, FEED, MAX_BYTES).await?;
    tokio::task::spawn_blocking(move || {
        let mut catalog = parse(&data, crate::updater::now())?;
        if let Err(error) = crate::storage::atomic_json(&cache_path(), &catalog) {
            catalog.warning = Some(format!(
                "Catalog loaded, but its cache could not be saved: {error:#}"
            ));
        }
        Ok(catalog)
    })
    .await?
}
pub async fn load_icon(client: &reqwest::Client, url: &str) -> Result<(Vec<u8>, [usize; 2])> {
    let url = icon_url(url)?;
    let path = crate::config::cache_dir()
        .join("store/icons")
        .join(format!("{}.png", key(&url)));
    let cached_path = path.clone();
    if let Ok(Ok(icon)) = tokio::task::spawn_blocking(move || read_icon(&cached_path)).await {
        return Ok(icon);
    }
    let data = crate::providers::bytes(client, &url, 8 * 1024 * 1024).await?;
    tokio::task::spawn_blocking(move || {
        let png = crate::metadata::icon_png(&data)?;
        let icon = decode_icon(&png)?;
        if let Err(error) = cache_icon(&path, &png) {
            tracing::debug!(%error, "Store icon loaded but could not be cached");
        }
        Ok(icon)
    })
    .await?
}
pub async fn load_screenshot(client: &reqwest::Client, url: &str) -> Result<(Vec<u8>, [usize; 2])> {
    let url = icon_url(url)?;
    let data = crate::providers::bytes(client, &url, 8 * 1024 * 1024).await?;
    tokio::task::spawn_blocking(move || decode_screenshot(&data)).await?
}
fn decode_screenshot(data: &[u8]) -> Result<(Vec<u8>, [usize; 2])> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?.thumbnail(1024, 768).to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Ok((image.into_raw(), size))
}
fn cache_icon(path: &Path, png: &[u8]) -> Result<()> {
    let parent = path.parent().context("Missing icon cache directory")?;
    fs::create_dir_all(parent)?;
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(png)?;
    file.persist(path)?;
    Ok(())
}
fn read_icon(path: &Path) -> Result<(Vec<u8>, [usize; 2])> {
    ensure!(
        fs::metadata(path)?.len() <= 1024 * 1024,
        "Cached icon exceeds size limit"
    );
    decode_icon(&fs::read(path)?)
}
fn decode_icon(data: &[u8]) -> Result<(Vec<u8>, [usize; 2])> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(192);
    limits.max_image_height = Some(192);
    // PNG decoding also needs compressed input and filter buffers, not just RGBA.
    limits.max_alloc = Some(4 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Ok((image.into_raw(), size))
}

#[cfg(test)]
mod screenshot_tests {
    use super::*;

    #[test]
    fn screenshots_preserve_aspect_ratio_and_reject_oversized_or_malformed_images() {
        let png = |width, height| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(width, height)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let (bytes, size) = decode_screenshot(&png(2048, 1024)).unwrap();
        assert_eq!(size, [1024, 512]);
        assert_eq!(bytes.len(), 1024 * 512 * 4);
        assert!(decode_screenshot(&png(4097, 1)).is_err());
        assert!(decode_screenshot(b"not an image").is_err());
    }
}
