//! Public GitHub release metadata, used when the REST API is in cooldown.
//! Links are restricted to assets of the confirmed repository and selected tag.
use super::*;
use scraper::{Html, Selector};
use std::collections::HashSet;

const PAGE_LIMIT: usize = 4 * 1024 * 1024;

fn route(repo: &url::Url, parts: &[&str]) -> Result<url::Url> {
    let mut url = repo.clone();
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid repository URL"))?
        .extend(parts.iter().copied());
    Ok(url)
}
fn selector(value: &str) -> Result<Selector> {
    Selector::parse(value).map_err(|_| anyhow::anyhow!("Invalid internal release selector"))
}
fn tag_from_url(repo: &url::Url, url: &url::Url) -> Result<String> {
    ensure!(
        url.origin() == repo.origin(),
        "Release lookup redirected away from GitHub"
    );
    let prefix = format!("{}/releases/tag/", repo.path());
    let raw = url
        .path()
        .strip_prefix(&prefix)
        .context("GitHub did not return a release tag for this repository")?;
    let tag = percent_encoding::percent_decode_str(raw)
        .decode_utf8()?
        .into_owned();
    ensure!(
        !tag.is_empty() && !tag.chars().any(char::is_control),
        "Invalid release tag"
    );
    Ok(tag)
}
/// Only an HTTP response's final URL may establish a repository transfer.
/// Links inside HTML continue to be restricted to that exact repository/tag.
fn repository_after_redirect(original: &url::Url, landed: &url::Url) -> Result<url::Url> {
    https(landed.as_str())?;
    ensure!(
        landed.origin() == original.origin(),
        "Release lookup redirected away from GitHub"
    );
    let parts: Vec<_> = landed
        .path_segments()
        .context("Missing repository in release response")?
        .collect();
    ensure!(
        parts.len() >= 3
            && parts[2] == "releases"
            && (parts.len() == 3
                || parts.len() == 4 && parts[3] == "latest"
                || parts.len() >= 5 && parts[3] == "tag"),
        "GitHub redirected to a page that is not a repository release page"
    );
    let mut canonical = landed.clone();
    canonical.set_path(&format!("/{}/{}", parts[0], parts[1]));
    github::repository_url(canonical.as_str())
}
fn first_release_link(repo: &url::Url, body: &[u8]) -> Result<url::Url> {
    let html = Html::parse_document(std::str::from_utf8(body)?);
    for link in html.select(&selector("a.Link--primary[href]")?) {
        if let Some(href) = link.value().attr("href")
            && let Ok(url) = repo.join(href)
            && tag_from_url(repo, &url).is_ok()
        {
            return Ok(url);
        }
    }
    bail!(
        "No published release found on the repository's Releases page; its layout may have changed"
    )
}
fn is_prerelease(body: &[u8]) -> Result<bool> {
    let html = Html::parse_document(std::str::from_utf8(body)?);
    Ok(html
        .select(&selector(".Label")?)
        .any(|n| n.text().collect::<String>().trim() == "Pre-release"))
}

pub(super) async fn resolve(
    client: &reqwest::Client,
    s: &UpdateSource,
    arch: &str,
    prerelease: bool,
    app: Option<&AppRecord>,
) -> Result<Release> {
    let repo = github::repository_url(&s.url)?;
    let page_url = if let Some(tag) = &s.release_tag {
        route(&repo, &["releases", "tag", tag])?
    } else if prerelease {
        route(&repo, &["releases"])?
    } else {
        route(&repo, &["releases", "latest"])?
    };
    let page = document(client, page_url.as_str(), PAGE_LIMIT).await?;
    let repo = repository_after_redirect(&repo, &page.url)?;
    let release_url = if s.release_tag.is_none() && prerelease {
        first_release_link(&repo, &page.body)?
    } else {
        ensure!(
            prerelease || !is_prerelease(&page.body)?,
            "This release is a prerelease; enable prereleases in Settings to use it"
        );
        page.url
    };
    let tag = tag_from_url(&repo, &release_url)?;
    if let Some(pinned) = &s.release_tag {
        ensure!(
            &tag == pinned,
            "GitHub returned a different tag than the configured release"
        );
    }
    let asset_url = route(&repo, &["releases", "expanded_assets", &tag])?;
    let page = document(client, asset_url.as_str(), PAGE_LIMIT).await?;
    ensure!(
        page.url.origin() == repo.origin(),
        "Asset listing redirected away from GitHub"
    );
    let assets = parse_assets(&repo, &tag, &page.body)?;
    let chosen = choose_for(assets.clone(), s, arch, app)?;
    github::finish_release(client, chosen, &assets, arch).await
}

fn parse_assets(repo: &url::Url, tag: &str, body: &[u8]) -> Result<Vec<Release>> {
    let html = Html::parse_document(std::str::from_utf8(body)?);
    let prefix = route(repo, &["releases", "download", tag, ""])?;
    let notes = route(repo, &["releases", "tag", tag])?.to_string();
    let mut assets = Vec::new();
    let mut seen = HashSet::new();
    let links = selector("a[href]")?;
    for item in html.select(&selector("li")?) {
        // The digest displayed beside each asset belongs only to that list item.
        let text = item.text().collect::<String>();
        let checksum = text
            .split_once("sha256:")
            .map(|(_, tail)| tail.trim_start().chars().take(64).collect::<String>())
            .filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()))
            .map(|s| s.to_ascii_lowercase());
        for link in item.select(&links) {
            let Some(href) = link.value().attr("href") else {
                continue;
            };
            let Ok(url) = repo.join(href) else {
                continue;
            };
            if url.origin() != repo.origin() || https(url.as_str()).is_err() {
                continue;
            }
            let Some(raw) = url.path().strip_prefix(prefix.path()) else {
                continue;
            };
            let Ok(name) = percent_encoding::percent_decode_str(raw).decode_utf8() else {
                continue;
            };
            if name.is_empty()
                || (name.contains('/') || name.contains('\\'))
                || name.chars().any(char::is_control)
                || !seen.insert(url.to_string())
            {
                continue;
            }
            ensure!(
                assets.len() < 1000,
                "GitHub release contains too many assets"
            );
            assets.push(Release {
                version: tag.into(),
                url: url.to_string(),
                notes_url: Some(notes.clone()),
                asset_name: name.into_owned(),
                checksum: checksum.clone(),
                checksum_kind: checksum.as_ref().map(|_| "sha256".into()),
                ..Default::default()
            });
        }
    }
    ensure!(
        !assets.is_empty(),
        "No downloadable assets found for this release; the release-page layout may have changed"
    );
    Ok(assets)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source() -> UpdateSource {
        UpdateSource {
            kind: SourceKind::GitHub,
            url: "https://github.com/owner/App".into(),
            verified: true,
            asset_pattern: String::new(),
            version: None,
            checksum: None,
            release_tag: None,
            signing_fingerprint: None,
        }
    }
    fn page(version: &str) -> String {
        format!(
            r#"<ul><li><a href="/owner/App/releases/download/{version}/App-{version}-aarch64.AppImage">ARM</a><span>sha256:{}</span></li><li><a href="/owner/App/releases/download/{version}/App-{version}-x86_64.AppImage">Linux</a><span>sha256:{}</span></li><li><a href="/other/Unrelated/releases/download/{version}/App-x86_64.AppImage">Wrong repository</a></li></ul>"#,
            "b".repeat(64),
            "a".repeat(64)
        )
    }
    #[test]
    fn same_repository_link_discovers_new_versions_and_correct_assets() {
        let s = source();
        let repo = github::repository_url(&s.url).unwrap();
        for version in ["v1.0", "v2.0"] {
            let assets = parse_assets(&repo, version, page(version).as_bytes()).unwrap();
            assert_eq!(assets.len(), 2);
            let release = choose(assets, &s, "x86_64").unwrap();
            assert_eq!(release.version, version);
            assert!(
                release
                    .url
                    .ends_with(&format!("App-{version}-x86_64.AppImage"))
            );
            let hash = "a".repeat(64);
            assert_eq!(release.checksum.as_deref(), Some(hash.as_str()));
        }
        assert_eq!(s.url, "https://github.com/owner/App");
    }
    #[test]
    fn ignores_release_notes_links_and_rejects_wrong_origins_and_tags() {
        let repo = github::repository_url(&source().url).unwrap();
        let html=br#"<a href="/owner/App/releases/tag/v999">A note</a><a class="Link--primary" href="/owner/App/releases/tag/v2">Release title</a>"#;
        assert_eq!(
            tag_from_url(&repo, &first_release_link(&repo, html).unwrap()).unwrap(),
            "v2"
        );
        assert!(
            tag_from_url(
                &repo,
                &https("https://evil.example/owner/App/releases/tag/v2").unwrap()
            )
            .is_err()
        );
        assert!(parse_assets(&repo, "v1", page("v2").as_bytes()).is_err());
        assert!(is_prerelease(br#"<span class="Label">Pre-release</span>"#).unwrap());
    }
    #[test]
    fn follows_github_transfer_responses_but_keeps_asset_identity_strict() {
        let original = https("https://github.com/old-owner/old-name").unwrap();
        let landed = https("https://github.com/new-owner/new-name/releases/tag/v2.0").unwrap();
        let repo = repository_after_redirect(&original, &landed).unwrap();
        assert_eq!(repo.as_str(), "https://github.com/new-owner/new-name");
        assert_eq!(tag_from_url(&repo, &landed).unwrap(), "v2.0");
        let html = br#"<ul>
          <li><a href="/new-owner/new-name/releases/download/v2.0/App-x86_64.AppImage">Current repository</a></li>
          <li><a href="/old-owner/old-name/releases/download/v2.0/Wrong-x86_64.AppImage">Old identity</a></li>
          <li><a href="/unrelated/repo/releases/download/v2.0/Other-x86_64.AppImage">Unrelated repository</a></li>
          <li><a href="/new-owner/new-name/releases/download/v3.0/Future-x86_64.AppImage">Wrong tag</a></li>
        </ul>"#;
        let assets = parse_assets(&repo, "v2.0", html).unwrap();
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].asset_name, "App-x86_64.AppImage");
        let old_assets = parse_assets(&original, "v2.0", html).unwrap();
        assert_eq!(old_assets.len(), 1);
        assert_eq!(old_assets[0].asset_name, "Wrong-x86_64.AppImage");
        for value in [
            "https://evil.example/new-owner/new-name/releases/tag/v2.0",
            "http://github.com/new-owner/new-name/releases/tag/v2.0",
            "https://github.com/login",
            "https://github.com/new-owner/new-name/issues/2",
        ] {
            let url = url::Url::parse(value).unwrap();
            assert!(repository_after_redirect(&original, &url).is_err());
        }
    }
}
