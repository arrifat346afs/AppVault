use super::*;
pub struct AppStream;
impl UpdateProvider for AppStream {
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
            let data = bytes(client, &s.url, 2 * 1024 * 1024).await?;
            parse_for(&data, s, arch, prerelease, app)
        })
    }
}
pub fn parse_releases(
    data: &[u8],
    s: &UpdateSource,
    arch: &str,
    prerelease: bool,
) -> Result<Release> {
    parse_for(data, s, arch, prerelease, None)
}
fn parse_for(
    data: &[u8],
    s: &UpdateSource,
    arch: &str,
    prerelease: bool,
    app: Option<&AppRecord>,
) -> Result<Release> {
    use quick_xml::{Reader, events::Event};
    let mut reader = Reader::from_reader(data);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<String> = vec![];
    let mut components = 0;
    let mut release: Option<Release> = None;
    let mut artifact: Option<Release> = None;
    let mut eligible = false;
    let mut artifact_ok = false;
    let mut checksum_kind = None;
    let mut releases = vec![];
    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                let tag = e.local_name().as_ref().to_owned();
                let attrs: std::collections::HashMap<_, _> = e
                    .attributes()
                    .flatten()
                    .map(|a| (a.key.as_ref().to_owned(), a.value.into_owned()))
                    .collect();
                match tag.as_str() {
                    "component" => components += 1,
                    "release" => {
                        eligible = prerelease || attrs.get("type").is_none_or(|s| s == "stable");
                        release = Some(Release {
                            version: attrs.get("version").cloned().unwrap_or_default(),
                            ..Default::default()
                        });
                    }
                    "artifact" => {
                        artifact = release.clone();
                        artifact_ok = eligible
                            && attrs.get("type").is_none_or(|s| s == "binary")
                            && attrs.get("platform").is_none_or(|p| {
                                p.contains("linux")
                                    && (p.starts_with(arch)
                                        || (arch == "aarch64" && p.starts_with("arm64")))
                            });
                    }
                    "checksum" => checksum_kind = attrs.get("type").cloned(),
                    _ => {}
                }
                ensure!(stack.len() < 64, "AppStream nesting limit exceeded");
                stack.push(tag);
            }
            Event::Text(t) => {
                let value = quick_xml::escape::unescape(t.as_ref())?.into_owned();
                if artifact_ok && let Some(a) = &mut artifact {
                    match stack.last().map(String::as_str) {
                        Some("location") => {
                            a.url = value.clone();
                            a.asset_name = https(&value)
                                .ok()
                                .and_then(|u| {
                                    u.path_segments()
                                        .and_then(|mut p| p.next_back())
                                        .map(str::to_owned)
                                })
                                .unwrap_or_default();
                        }
                        Some("filename") => a.asset_name = value,
                        Some("checksum")
                            if matches!(
                                checksum_kind.as_deref(),
                                Some("sha256" | "sha-256" | "sha1" | "sha-1")
                            ) =>
                        {
                            a.checksum = Some(value);
                            a.checksum_kind = checksum_kind.clone();
                        }
                        _ => {}
                    }
                } else if artifact.is_none()
                    && stack.last().is_some_and(|s| s == "url")
                    && let Some(r) = &mut release
                {
                    r.notes_url = Some(value);
                }
            }
            Event::End(e) => {
                match e.local_name().as_ref() {
                    "artifact" => {
                        if let Some(a) = artifact.take()
                            && artifact_ok
                            && compatible(&a.asset_name, arch)
                            && glob(&s.asset_pattern, &a.asset_name)
                        {
                            releases.push(a);
                        }
                        artifact_ok = false;
                    }
                    "release" => {
                        release = None;
                        eligible = false;
                    }
                    _ => {}
                }
                stack.pop();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    ensure!(
        components <= 1 || !s.asset_pattern.is_empty(),
        "Multi-application AppStream feeds require an exact application asset pattern"
    );
    releases.sort_by(|a, b| {
        compare_versions(&b.version, &a.version).unwrap_or(std::cmp::Ordering::Equal)
    });
    let version = releases
        .first()
        .context("No eligible AppStream release with a compatible AppImage artifact")?
        .version
        .clone();
    releases.retain(|r| r.version == version);
    choose_for(releases, s, arch, app)
}
