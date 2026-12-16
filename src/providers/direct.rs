//! Inspect a direct endpoint's headers without downloading or executing the image.
use super::*;
use reqwest::header::{CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};

pub(crate) async fn inspect_endpoint(
    client: &reqwest::Client,
    source: &UpdateSource,
    arch: &str,
) -> Result<Release> {
    let original = https(&source.url)?;
    rate_limit::ensure_ready(original.host_str().context("Missing source host")?)?;
    let mut response = client
        .head(original.clone())
        .timeout(Duration::from_secs(20))
        .send()
        .await?;
    let ranged = matches!(response.status().as_u16(), 405 | 501);
    if ranged {
        // Some official endpoints only implement GET. Drop this response after
        // headers; even if Range is ignored, no application body is buffered.
        response = client
            .get(original)
            .header(RANGE, "bytes=0-0")
            .timeout(Duration::from_secs(20))
            .send()
            .await?;
    }
    let url = https(response.url().as_str())?;
    if let Some(error) = rate_limit::response_error(
        url.host_str().context("Missing download host")?,
        response.status(),
        response.headers(),
        &[],
    ) {
        return Err(error.into());
    }
    let response = response.error_for_status()?;
    ensure!(
        !response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| s.to_ascii_lowercase().contains("text/html")),
        "The download endpoint returned a web page instead of an AppImage"
    );
    let url_name = url
        .path_segments()
        .and_then(|mut p| p.next_back())
        .and_then(|s| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .ok()
                .map(|s| s.into_owned())
        })
        .filter(|s| crate::installer::safe_filename(s));
    let header_name = response
        .headers()
        .get(CONTENT_DISPOSITION)
        .and_then(|h| h.to_str().ok())
        .and_then(disposition_filename);
    if let (Some(header), Some(path)) = (&header_name, &url_name)
        && let (Some(a), Some(b)) = (
            crate::versions::from_appimage_filename(header),
            crate::versions::from_appimage_filename(path),
        )
    {
        ensure!(
            compare_versions(&a, &b) == Some(std::cmp::Ordering::Equal),
            "Download response filename and URL expose conflicting versions"
        );
    }
    let name = header_name.or(url_name).unwrap_or_default();
    ensure!(
        name.is_empty() || compatible(&name, arch),
        "Download endpoint names an incompatible AppImage"
    );
    let size = if ranged && response.status() == reqwest::StatusCode::PARTIAL_CONTENT {
        response
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.rsplit_once('/'))
            .and_then(|(_, total)| total.parse().ok())
    } else {
        response
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.parse().ok())
    };
    Ok(Release {
        version: crate::versions::from_appimage_filename(&name).unwrap_or_default(),
        url: url.to_string(),
        asset_name: name,
        size,
        checksum: source.checksum.clone(),
        checksum_kind: source.checksum.as_ref().map(|_| "sha256".into()),
        ..Default::default()
    })
}

fn disposition_filename(value: &str) -> Option<String> {
    if value.len() > 4096 {
        return None;
    }
    let fields: Vec<_> = value
        .split(';')
        .skip(1)
        .filter_map(|s| s.trim().split_once('='))
        .collect();
    let encoded = fields
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("filename*"))
        .and_then(|(_, s)| s.trim().trim_matches('"').split_once("''"))
        .filter(|(charset, _)| charset.eq_ignore_ascii_case("utf-8"))
        .and_then(|(_, s)| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .ok()
                .map(|s| s.into_owned())
        });
    let plain = fields
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("filename"))
        .map(|(_, s)| s.trim().trim_matches('"').to_owned());
    encoded
        .or(plain)
        .filter(|s| crate::installer::safe_filename(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_only_safe_appimage_response_filenames() {
        assert_eq!(
            disposition_filename("attachment; filename=\"LM-Studio-0.4.31-1-x64.AppImage\"")
                .as_deref(),
            Some("LM-Studio-0.4.31-1-x64.AppImage")
        );
        assert_eq!(
            disposition_filename("attachment; filename*=UTF-8''An%20App-1.2.3-x86_64.AppImage")
                .as_deref(),
            Some("An App-1.2.3-x86_64.AppImage")
        );
        assert!(disposition_filename("attachment; filename=\"../../bad.AppImage\"").is_none());
        assert!(disposition_filename("attachment; filename*=UTF-8''app%00.AppImage").is_none());
    }
}
