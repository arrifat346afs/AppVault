use super::*;
pub struct Zsync;
impl UpdateProvider for Zsync {
    fn resolve<'a>(
        &'a self,
        client: &'a reqwest::Client,
        s: &'a UpdateSource,
        arch: &'a str,
        _: bool,
    ) -> ProviderFuture<'a> {
        Box::pin(async move {
            let mut r = resolve_control(client, &s.url, arch).await?;
            if let Some(v) = &s.version {
                r.version = v.clone();
            }
            Ok(r)
        })
    }
}
pub async fn resolve_control(
    client: &reqwest::Client,
    control: &str,
    arch: &str,
) -> Result<Release> {
    // Read only the header. Large binary block-checksum tables need not be buffered.
    let mut response = client
        .get(https(control)?)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await?
        .error_for_status()?;
    let mut header = vec![];
    while let Some(chunk) = response.chunk().await? {
        let n = (64 * 1024 - header.len()).min(chunk.len());
        header.extend_from_slice(&chunk[..n]);
        if header.windows(2).any(|s| s == b"\n\n") || header.windows(4).any(|s| s == b"\r\n\r\n") {
            break;
        }
        ensure!(header.len() < 64 * 1024, "Zsync header too large");
    }
    parse_control(&header, control, arch)
}
pub fn parse_control(data: &[u8], control: &str, arch: &str) -> Result<Release> {
    let end = data
        .windows(2)
        .position(|s| s == b"\n\n")
        .or_else(|| data.windows(4).position(|s| s == b"\r\n\r\n"))
        .context("Incomplete zsync header")?;
    let text = std::str::from_utf8(&data[..end])?;
    let fields: std::collections::HashMap<_, _> = text
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect();
    ensure!(fields.contains_key("zsync"), "Invalid zsync control file");
    let name = *fields.get("Filename").context("Zsync filename missing")?;
    ensure!(
        compatible(name, arch),
        "Incompatible zsync AppImage filename"
    );
    let base = https(control)?;
    let url = base.join(fields.get("URL").copied().unwrap_or(name))?;
    https(url.as_str())?;
    let checksum = fields.get("SHA-1").context("Zsync SHA-1 missing")?;
    ensure!(
        checksum.len() == 40 && checksum.chars().all(|c| c.is_ascii_hexdigit()),
        "Invalid zsync SHA-1"
    );
    let version = version_from_filename(name).unwrap_or_default();
    Ok(Release {
        version,
        url: url.to_string(),
        asset_name: name.into(),
        checksum: Some(checksum.to_lowercase()),
        checksum_kind: Some("sha1".into()),
        size: fields.get("Length").and_then(|s| s.parse().ok()),
        ..Default::default()
    })
}
fn version_from_filename(name: &str) -> Option<String> {
    name.split(['-', '_'])
        .find(|part| {
            part.chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit() || c == 'v')
                && part.contains('.')
                && part.chars().any(|c| c.is_ascii_digit())
        })
        .map(|s| {
            s.trim_end_matches(".AppImage")
                .trim_end_matches(".appimage")
                .trim_start_matches('v')
                .to_owned()
        })
}
