use super::*;
pub struct GitHub;
impl UpdateProvider for GitHub {
    fn resolve<'a>(
        &'a self,
        client: &'a reqwest::Client,
        s: &'a UpdateSource,
        arch: &'a str,
        prerelease: bool,
    ) -> ProviderFuture<'a> {
        Box::pin(async move {
            let url = https(&s.url)?;
            ensure!(
                url.host_str() == Some("github.com"),
                "Expected a github.com repository URL"
            );
            let segments: Vec<_> = url
                .path_segments()
                .context("Missing repository")?
                .filter(|s| !s.is_empty())
                .collect();
            ensure!(
                segments.len() == 2,
                "Repository URL must be https://github.com/owner/repo"
            );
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
                });
            }
            let mut chosen = choose(assets, s, arch)?;
            if chosen.asset_name.ends_with(".zsync") {
                let mut resolved = zsync::resolve_control(client, &chosen.url, arch).await?;
                resolved.version = chosen.version;
                resolved.notes_url = chosen.notes_url;
                return Ok(resolved);
            }
            let all = release["assets"].as_array().context("Missing assets")?;
            // Prefer a publisher checksum when the API has no digest. Ambiguous
            // manifests are ignored rather than guessing which digest applies.
            if chosen.checksum.is_none() {
                for asset in all {
                    let name = asset["name"].as_str().unwrap_or("");
                    if ([
                        "SHA256SUMS",
                        "SHA256SUMS.txt",
                        "sha256sums.txt",
                        "checksums.txt",
                    ]
                    .contains(&name)
                        || name == format!("{}.sha256", chosen.asset_name))
                        && let Some(url) = asset["browser_download_url"].as_str()
                    {
                        let data = bytes(client, url, 1024 * 1024).await?;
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
            chosen.signature_url = all
                .iter()
                .find(|a| {
                    a["name"].as_str().is_some_and(|n| {
                        n == format!("{}.asc", chosen.asset_name)
                            || n == format!("{}.sig", chosen.asset_name)
                    })
                })
                .and_then(|a| a["browser_download_url"].as_str())
                .map(str::to_owned);
            Ok(chosen)
        })
    }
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
