use super::*;
pub struct GitLab;
impl UpdateProvider for GitLab {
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
            let repo = https(&s.url)?;
            let project = repo.path().trim_matches('/').trim_end_matches(".git");
            ensure!(project.contains('/'), "Missing GitLab project path");
            let encoded: String =
                url::form_urlencoded::byte_serialize(project.as_bytes()).collect();
            let api = format!(
                "{}/api/v4/projects/{encoded}/releases?per_page=50",
                repo.origin().ascii_serialization()
            );
            let data = json(client, &api).await?;
            let r = data
                .as_array()
                .context("Invalid GitLab response")?
                .iter()
                .find(|r| {
                    let tag = r["tag_name"].as_str().unwrap_or("").to_lowercase();
                    prerelease
                        || !["alpha", "beta", "rc", "nightly", "preview"]
                            .iter()
                            .any(|s| tag.contains(s))
                })
                .context("No eligible release")?;
            let version = r["tag_name"].as_str().context("Missing tag")?;
            let mut assets = vec![];
            for a in r["assets"]["links"]
                .as_array()
                .context("No release assets")?
            {
                let Some(url) = a["direct_asset_url"].as_str().or_else(|| a["url"].as_str()) else {
                    continue;
                };
                let name = a["name"]
                    .as_str()
                    .filter(|s| s.to_lowercase().ends_with(".appimage"))
                    .map(str::to_owned)
                    .unwrap_or_else(|| url.rsplit('/').next().unwrap_or("").to_owned());
                assets.push(Release {
                    version: version.into(),
                    url: url.into(),
                    asset_name: name,
                    notes_url: r["_links"]["self"].as_str().map(str::to_owned),
                    ..Default::default()
                });
            }
            choose_for(assets, s, arch, app)
        })
    }
}
