use super::*;
pub struct GitHub;
/// Accept the repository and its ordinary Releases landing pages.
/// Asset and tag URLs remain explicit choices rather than silently choosing a release.
pub fn repository_url(value: &str) -> Result<url::Url> {
    let mut url = https(value)?;
    ensure!(
        url.host_str() == Some("github.com"),
        "Expected a github.com repository URL"
    );
    let parts: Vec<_> = url
        .path_segments()
        .context("Missing repository")?
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    ensure!(
        parts.len() == 2
            || (parts.len() == 3 && parts[2] == "releases")
            || (parts.len() == 4 && parts[2] == "releases" && parts[3] == "latest"),
        "Use https://github.com/owner/repo or its /releases page. For a download link, choose Direct HTTPS download."
    );
    let owner = &parts[0];
    let repo = parts[1].trim_end_matches(".git");
    ensure!(!repo.is_empty(), "Missing repository name");
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid repository URL"))?
        .clear()
        .push(owner)
        .push(repo);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}
impl UpdateProvider for GitHub {
    fn resolve<'a>(
        &'a self,
        client: &'a reqwest::Client,
        s: &'a UpdateSource,
        arch: &'a str,
        prerelease: bool,
    ) -> ProviderFuture<'a> {
        self.resolve_for(client, s, arch, prerelease, None)
    }

    fn resolve_for<'a>(
        &'a self,
        client: &'a reqwest::Client,
        s: &'a UpdateSource,
        arch: &'a str,
        prerelease: bool,
        app: Option<&'a AppRecord>,
    ) -> ProviderFuture<'a> {
        Box::pin(async move {
            match resolve_api(client, s, arch, prerelease, app).await {
                Ok(release) => Ok(release),
                Err(api_error)
                    if api_error
                        .downcast_ref::<rate_limit::RateLimited>()
                        .is_some_and(|e| e.host == "api.github.com") =>
                {
                    match super::github_web::resolve(client, s, arch, prerelease, app).await {
                        Ok(release) => Ok(release),
                        Err(web_error)
                            if web_error.downcast_ref::<AssetSelectionError>().is_some() =>
                        {
                            Err(web_error)
                        }
                        Err(web_error)
                            if web_error
                                .downcast_ref::<rate_limit::RateLimited>()
                                .is_some() =>
                        {
                            Err(web_error.context(
                                "GitHub API and release-page lookup are temporarily rate limited",
                            ))
                        }
                        Err(web_error) => Err(api_error.context(format!(
                            "GitHub API is paused; release-page lookup also failed: {web_error:#}"
                        ))),
                    }
                }
                Err(error) => Err(error),
            }
        })
    }
}

async fn resolve_api(
    client: &reqwest::Client,
    s: &UpdateSource,
    arch: &str,
    prerelease: bool,
    app: Option<&AppRecord>,
) -> Result<Release> {
    let url = repository_url(&s.url)?;
    let segments: Vec<_> = url
        .path_segments()
        .context("Missing repository")?
        .filter(|s| !s.is_empty())
        .collect();
    let mut api = format!(
        "https://api.github.com/repos/{}/{}/releases?per_page=50",
        segments[0],
        segments[1].trim_end_matches(".git")
    );
    if let Some(tag) = &s.release_tag {
        let mut url = url::Url::parse(&api)?;
        url.set_query(None);
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid API URL"))?
            .push("tags")
            .push(tag);
        api = url.to_string();
    }
    let data = json(client, &api).await?;
    let releases = if s.release_tag.is_some() {
        serde_json::json!([data])
    } else {
        data
    };
    let release = releases
        .as_array()
        .context("Invalid GitHub response")?
        .iter()
        .find(|r| r["draft"] != true && (prerelease || r["prerelease"] != true))
        .context("No eligible release")?;
    let version = release["tag_name"]
        .as_str()
        .context("Missing release version")?;
    let mut assets = vec![];
    for a in release["assets"].as_array().context("Missing assets")? {
        let Some(name) = a["name"].as_str() else {
            continue;
        };
        let Some(url) = a["browser_download_url"].as_str() else {
            continue;
        };
        let digest = a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:"));
        assets.push(Release {
            version: version.into(),
            url: url.into(),
            asset_name: name.into(),
            notes_url: release["html_url"].as_str().map(str::to_owned),
            checksum: digest.map(str::to_owned),
            checksum_kind: digest.map(|_| "sha256".into()),
            size: a["size"].as_u64(),
            signature_url: None,
            parts: Vec::new(),
        });
    }
    finish_release(
        client,
        choose_for(assets.clone(), s, arch, app)?,
        &assets,
        arch,
    )
    .await
}

pub(super) async fn finish_release(
    client: &reqwest::Client,
    mut chosen: Release,
    assets: &[Release],
    arch: &str,
) -> Result<Release> {
    if chosen.asset_name.ends_with(".zsync") {
        let mut resolved = zsync::resolve_control(client, &chosen.url, arch).await?;
        resolved.version = chosen.version;
        resolved.notes_url = chosen.notes_url;
        return Ok(resolved);
    }
    if chosen.checksum.is_none() {
        for asset in assets {
            let name = asset.asset_name.as_str();
            if [
                "SHA256SUMS",
                "SHA256SUMS.txt",
                "sha256sums.txt",
                "checksums.txt",
            ]
            .contains(&name)
                || name == format!("{}.sha256", chosen.asset_name)
            {
                let data = bytes(client, &asset.url, 1024 * 1024).await?;
                if let Some(hash) =
                    checksum_manifest(&String::from_utf8_lossy(&data), &chosen.asset_name)
                {
                    chosen.checksum = Some(hash);
                    chosen.checksum_kind = Some("sha256".into());
                    break;
                }
            }
        }
    }
    chosen.signature_url = assets
        .iter()
        .find(|a| {
            a.asset_name == format!("{}.asc", chosen.asset_name)
                || a.asset_name == format!("{}.sig", chosen.asset_name)
        })
        .map(|a| a.url.clone());
    ensure!(
        chosen.parts.is_empty() || chosen.checksum.is_some() || chosen.signature_url.is_some(),
        "This AppImage is split into multiple files, but no checksum or signature for the complete image was published. The original application was retained."
    );
    Ok(chosen)
}

pub fn checksum_manifest(text: &str, filename: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let digest = parts.next()?;
        if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let name = parts.collect::<Vec<_>>().join(" ");
        if name.trim_start_matches('*') == filename
            || (name.is_empty() && text.lines().count() == 1)
        {
            Some(digest.to_lowercase())
        } else {
            None
        }
    })
}
