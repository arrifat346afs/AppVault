//! Update providers resolve releases; they never install or execute anything.
pub mod appstream;
mod assets;
pub(crate) mod direct;
pub mod github;
mod github_web;
pub mod gitlab;
pub mod rate_limit;
pub mod zsync;
use crate::model::{AppRecord, Metadata, Release, SourceKind, UpdateSource, UpdateState};
use anyhow::{Context, Result, bail, ensure};
pub(crate) use assets::choose_for;
pub use assets::remember_asset;
pub(crate) use assets::split_name as split_asset_name;
pub use assets::{AssetSelectionError, choose};
use std::{future::Future, pin::Pin, time::Duration};

pub type ProviderFuture<'a> = Pin<Box<dyn Future<Output = Result<Release>> + Send + 'a>>;
pub trait UpdateProvider: Send + Sync {
    fn resolve<'a>(
        &'a self,
        client: &'a reqwest::Client,
        source: &'a UpdateSource,
        arch: &'a str,
        prerelease: bool,
    ) -> ProviderFuture<'a>;

    fn resolve_for<'a>(
        &'a self,
        client: &'a reqwest::Client,
        source: &'a UpdateSource,
        arch: &'a str,
        prerelease: bool,
        _app: Option<&'a AppRecord>,
    ) -> ProviderFuture<'a> {
        self.resolve(client, source, arch, prerelease)
    }
}
pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("AppVault/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::limited(8))
        .build()?)
}
pub fn https(value: &str) -> Result<url::Url> {
    let url = url::Url::parse(value)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "A credential-free HTTPS URL is required"
    );
    Ok(url)
}
pub(crate) struct Document {
    pub url: url::Url,
    pub body: Vec<u8>,
}
pub async fn bytes(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    Ok(document(client, url, limit).await?.body)
}
pub(crate) async fn document(
    client: &reqwest::Client,
    url: &str,
    limit: usize,
) -> Result<Document> {
    let parsed = https(url)?;
    let host = parsed.host_str().context("Missing source host")?;
    rate_limit::ensure_ready(host)?;
    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await?;
    let status = response.status();
    let final_url = response.url().clone();
    let headers = response.headers().clone();
    if let Some(error) = rate_limit::response_error(host, status, &headers, b"") {
        return Err(error.into());
    }
    // HTTP error bodies are bounded independently of the normal metadata limit.
    let limit = if status.is_success() {
        limit
    } else {
        64 * 1024
    };
    ensure!(
        response.content_length().is_none_or(|n| n <= limit as u64),
        "Remote metadata is too large"
    );
    let mut out = vec![];
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            out.len() + chunk.len() <= limit,
            "Remote metadata exceeds size limit"
        );
        out.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        if let Some(error) = rate_limit::response_error(host, status, &headers, &out) {
            return Err(error.into());
        }
        let message = serde_json::from_slice::<serde_json::Value>(&out)
            .ok()
            .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_owned))
            .map(|s| {
                s.chars()
                    .filter(|c| !c.is_control())
                    .take(300)
                    .collect::<String>()
            })
            .unwrap_or_default();
        bail!(
            "Update server returned HTTP {status} for {url}{}",
            if message.is_empty() {
                String::new()
            } else {
                format!(": {message}")
            }
        );
    }
    Ok(Document {
        url: final_url,
        body: out,
    })
}
pub fn retry_ready(app: &AppRecord, now: u64) -> bool {
    app.retry_after.is_none_or(|t| t <= now) || api_fallback_available(app)
}
fn api_fallback_available(app: &AppRecord) -> bool {
    app.source
        .as_ref()
        .is_some_and(|s| s.kind == SourceKind::GitHub)
        && app
            .retry_host
            .as_deref()
            .is_none_or(|h| h == "api.github.com")
}
pub fn ensure_retry_allowed(app: &AppRecord) -> Result<()> {
    if let Some(retry_at) = app.retry_after.filter(|t| *t > crate::updater::now()) {
        let host = app.retry_host.clone().unwrap_or_else(|| {
            app.source
                .as_ref()
                .and_then(|s| {
                    if s.kind == SourceKind::GitHub {
                        Some("api.github.com".into())
                    } else {
                        https(&s.url)
                            .ok()
                            .and_then(|u| u.host_str().map(str::to_owned))
                    }
                })
                .unwrap_or_else(|| "Update server".into())
        });
        rate_limit::defer(&host, retry_at);
        // The API cooldown still applies. A public release page is an independent
        // metadata source and is allowed to resolve the same confirmed repository.
        if api_fallback_available(app) {
            return Ok(());
        }
        return Err(rate_limit::RateLimited { host, retry_at }.into());
    }
    Ok(())
}
pub fn record_check_error(app: &mut AppRecord, error: &anyhow::Error) {
    let selection = error.downcast_ref::<AssetSelectionError>();
    app.asset_choices = selection.map(|e| e.choices.clone()).unwrap_or_default();
    app.retry_after = error
        .downcast_ref::<rate_limit::RateLimited>()
        .map(|e| e.retry_at);
    app.retry_host = error
        .downcast_ref::<rate_limit::RateLimited>()
        .map(|e| e.host.clone());
    app.update_state = if !app.asset_choices.is_empty() {
        UpdateState::NeedsAssetSelection
    } else if app.retry_after.is_some() {
        UpdateState::RateLimited
    } else {
        UpdateState::Failed
    };
    app.release = None;
    app.error = Some(format!("{error:#}"));
}
pub async fn json(client: &reqwest::Client, url: &str) -> Result<serde_json::Value> {
    Ok(serde_json::from_slice(
        &bytes(client, url, 8 * 1024 * 1024).await?,
    )?)
}
pub fn discover(m: &Metadata) -> Option<UpdateSource> {
    let mut source = UpdateSource {
        kind: SourceKind::Direct,
        url: String::new(),
        verified: false,
        asset_pattern: String::new(),
        version: None,
        checksum: None,
        release_tag: None,
        signing_fingerprint: None,
    };
    if let Some(info) = &m.update_info {
        let p: Vec<_> = info.split('|').collect();
        match p.as_slice() {
            ["gh-releases-zsync", owner, repo, channel, pattern]
                if !owner.is_empty()
                    && !repo.is_empty()
                    && !owner.contains('/')
                    && !repo.contains('/') =>
            {
                source.kind = SourceKind::GitHub;
                source.url = format!("https://github.com/{owner}/{repo}");
                source.asset_pattern = pattern.to_string();
                if !["latest", "latest-pre", "latest-all"].contains(channel) {
                    source.release_tag = Some(channel.to_string());
                }
                return Some(source);
            }
            ["zsync", url] if https(url).is_ok() => {
                source.kind = SourceKind::Zsync;
                source.url = url.to_string();
                return Some(source);
            }
            _ => {}
        }
    }
    if let Some(repo) = &m.repository
        && let Ok(url) = https(repo)
    {
        match url.host_str() {
            Some("github.com") => source.kind = SourceKind::GitHub,
            Some("gitlab.com") => source.kind = SourceKind::GitLab,
            _ => return None,
        }
        source.url = repo.clone();
        return Some(source);
    }
    None
}
pub async fn resolve(
    client: &reqwest::Client,
    s: &UpdateSource,
    arch: &str,
    prerelease: bool,
) -> Result<Release> {
    resolve_inner(client, s, arch, prerelease, None).await
}

pub async fn resolve_for_app(
    client: &reqwest::Client,
    app: &AppRecord,
    prerelease: bool,
) -> Result<Release> {
    let source = app
        .source
        .as_ref()
        .context("Configure an update source first")?;
    resolve_inner(
        client,
        source,
        &app.metadata.architecture,
        prerelease,
        Some(app),
    )
    .await
}

async fn resolve_inner(
    client: &reqwest::Client,
    s: &UpdateSource,
    arch: &str,
    prerelease: bool,
    app: Option<&AppRecord>,
) -> Result<Release> {
    ensure!(s.verified, "Confirm the update source before contacting it");
    https(&s.url)?;
    let release = match s.kind {
        SourceKind::GitHub => {
            github::GitHub
                .resolve_for(client, s, arch, prerelease, app)
                .await?
        }
        SourceKind::GitLab => {
            gitlab::GitLab
                .resolve_for(client, s, arch, prerelease, app)
                .await?
        }
        SourceKind::Zsync => zsync::Zsync.resolve(client, s, arch, prerelease).await?,
        SourceKind::AppStream => {
            appstream::AppStream
                .resolve_for(client, s, arch, prerelease, app)
                .await?
        }
        SourceKind::Direct => {
            let name = url::Url::parse(&s.url)?
                .path_segments()
                .and_then(|mut p| p.next_back())
                .unwrap_or("")
                .to_string();
            let version = s
                .version
                .clone()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| crate::versions::from_appimage_filename(&name))
                .unwrap_or_default();
            // Official download endpoints can redirect and need not end in .AppImage.
            // A labelled filename is a useful early check; the downloaded ELF and
            // filesystem are always validated before replacement by the updater.
            if name.to_ascii_lowercase().ends_with(".appimage") {
                ensure!(
                    compatible(&name, arch),
                    "Direct URL names an incompatible AppImage"
                );
            }
            Release {
                version,
                url: s.url.clone(),
                asset_name: name,
                checksum: s.checksum.clone(),
                checksum_kind: s.checksum.as_ref().map(|_| "sha256".into()),
                ..Default::default()
            }
        }
    };
    https(&release.url)?;
    Ok(release)
}
pub async fn check(client: &reqwest::Client, app: &mut AppRecord, prerelease: bool) {
    crate::metadata::fill_filename_version(&mut app.metadata, &app.path);
    let Some(source) = &app.source else {
        app.update_state = UpdateState::NotConfigured;
        return;
    };
    if !source.verified {
        app.update_state = UpdateState::NeedsConfirmation;
        return;
    }
    if let Err(error) = ensure_retry_allowed(app) {
        record_check_error(app, &error);
        return;
    }
    app.error = None;
    app.retry_after = None;
    app.retry_host = None;
    app.checked_at = Some(crate::updater::now());
    match resolve_for_app(client, app, prerelease).await {
        Ok(mut release) => {
            if source.kind == SourceKind::Direct && release.version.trim().is_empty() {
                match direct::inspect_endpoint(client, source, &app.metadata.architecture).await {
                    Ok(inspected) => release = inspected,
                    Err(error) => {
                        record_check_error(app, &error);
                        return;
                    }
                }
            }
            if source.kind == SourceKind::GitHub {
                app.retry_after = rate_limit::retry_at("api.github.com");
                app.retry_host = app.retry_after.map(|_| "api.github.com".into());
            }
            app.update_state = version_state(app.metadata.version.as_deref(), &release.version);
            remember_asset(app, &release);
            app.asset_choices.clear();
            app.release = Some(release);
        }
        Err(e) => {
            record_check_error(app, &e);
        }
    }
}
pub fn version_state(installed: Option<&str>, latest: &str) -> UpdateState {
    match installed.and_then(|v| compare_versions(latest.trim(), v.trim())) {
        Some(std::cmp::Ordering::Greater) => UpdateState::Available,
        Some(_) => UpdateState::UpToDate,
        None => UpdateState::UnknownVersion,
    }
}
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    use version_compare::Cmp;
    if !a.chars().any(|c| c.is_ascii_digit()) || !b.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    match version_compare::compare(
        a.trim().trim_start_matches(['v', 'V']),
        b.trim().trim_start_matches(['v', 'V']),
    )
    .ok()?
    {
        Cmp::Lt => Some(std::cmp::Ordering::Less),
        Cmp::Eq => Some(std::cmp::Ordering::Equal),
        Cmp::Gt => Some(std::cmp::Ordering::Greater),
        _ => None,
    }
}
pub fn compatible(name: &str, arch: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let n = n.strip_suffix(".zsync").unwrap_or(&n);
    if !n.ends_with(".appimage")
        || n.contains("windows")
        || n.contains("darwin")
        || n.contains("macos")
    {
        return false;
    }
    let groups: &[(&str, &[&str])] = &[
        ("x86_64", &["x86_64", "amd64", "x64"]),
        ("aarch64", &["aarch64", "arm64"]),
        ("i686", &["i386", "i686", "x86-32"]),
        ("arm", &["armv7", "armhf", "armv6"]),
        ("riscv64", &["riscv64"]),
    ];
    let tagged: Vec<_> = groups
        .iter()
        .filter(|(_, tags)| tags.iter().any(|tag| n.contains(tag)))
        .collect();
    if tagged.is_empty() {
        return arch != "unknown";
    }
    tagged.len() == 1 && tagged[0].0 == arch
}
pub fn glob(pattern: &str, value: &str) -> bool {
    if pattern.is_empty() {
        return true;
    }
    // A small, bounded wildcard matcher; embedded patterns are never shell patterns.
    let (p, v) = (pattern.as_bytes(), value.as_bytes());
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < v.len() {
        if i < p.len() && (p[i] == b'?' || p[i] == v[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == b'*' {
            star = Some(i);
            i += 1;
            mark = j;
        } else if let Some(s) = star {
            mark += 1;
            j = mark;
            i = s + 1;
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == b'*' {
        i += 1;
    }
    i == p.len()
}
