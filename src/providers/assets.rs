use super::{compatible, glob};
use crate::model::{
    AppRecord, AssetChoice, AssetHint, Release, ReleasePart, SourceKind, UpdateSource,
};
use anyhow::{Result, ensure};
use std::{collections::BTreeMap, fmt};

#[derive(Debug)]
pub struct AssetSelectionError {
    pub choices: Vec<AssetChoice>,
    message: String,
}
impl fmt::Display for AssetSelectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for AssetSelectionError {}

/// Numeric .part00, .part01, ... files represent one image, never individual images.
pub(crate) fn split_name(name: &str) -> Option<(&str, usize)> {
    let (base, index) = name.rsplit_once(".part")?;
    if !base.to_ascii_lowercase().ends_with(".appimage")
        || index.len() < 2
        || index.len() > 3
        || !index.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((base, index.parse().ok()?))
}

fn assembled_assets(assets: Vec<Release>, arch: &str, pattern: &str) -> Result<Vec<Release>> {
    let mut images = Vec::new();
    let mut groups = BTreeMap::<(String, String), Vec<(usize, Release)>>::new();
    for asset in assets {
        if let Some((base, index)) = split_name(&asset.asset_name) {
            if compatible(base, arch) {
                groups
                    .entry((base.into(), asset.version.clone()))
                    .or_default()
                    .push((index, asset));
            }
        } else if compatible(&asset.asset_name, arch) {
            images.push(asset);
        }
    }
    for ((name, version), mut parts) in groups {
        // Prefer the complete image if the publisher also offers it unsplit.
        if images
            .iter()
            .any(|r| r.asset_name == name && r.version == version)
        {
            continue;
        }
        parts.sort_by_key(|(index, _)| *index);
        let complete = (2..=128).contains(&parts.len())
            && parts
                .iter()
                .enumerate()
                .all(|(expected, (index, _))| expected == *index);
        if !complete && !glob(pattern, &name) {
            continue;
        }
        ensure!(
            complete,
            "Incomplete or duplicate split AppImage parts for {name}; expected consecutive files starting at .part00"
        );
        let size = parts
            .iter()
            .try_fold(0u64, |total, (_, p)| total.checked_add(p.size?));
        let first = &parts[0].1;
        images.push(Release {
            version,
            asset_name: name,
            url: first.url.clone(),
            notes_url: first.notes_url.clone(),
            size,
            parts: parts
                .into_iter()
                .map(|(_, p)| ReleasePart {
                    url: p.url,
                    asset_name: p.asset_name,
                    size: p.size,
                    checksum: p.checksum.filter(|_| {
                        matches!(p.checksum_kind.as_deref(), Some("sha256" | "sha-256"))
                    }),
                })
                .collect(),
            ..Default::default()
        });
    }
    Ok(images)
}

// Only replace a complete release version with a wildcard. Digit boundaries
// prevent v1.2 from accidentally matching 11.2 or 1.20, for example.
fn version_range(asset: &Release) -> Option<std::ops::Range<usize>> {
    let version = asset.version.trim_start_matches(['v', 'V']);
    if version.is_empty() || !version.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    asset
        .asset_name
        .match_indices(version)
        .find_map(|(start, _)| {
            let end = start + version.len();
            let before = asset.asset_name[..start].chars().next_back();
            let after = asset.asset_name[end..].chars().next();
            let boundary = |c: char| !c.is_ascii_alphanumeric() && c != '.';
            let before_ok = before.is_none_or(boundary)
                || matches!(before, Some('v' | 'V'))
                    && asset.asset_name[..start - 1]
                        .chars()
                        .next_back()
                        .is_none_or(boundary);
            let after_ok = after.is_none_or(boundary)
                || asset.asset_name[end..]
                    .to_ascii_lowercase()
                    .starts_with(".appimage");
            (before_ok && after_ok).then_some(start..end)
        })
}

fn choices(assets: &[Release]) -> Vec<AssetChoice> {
    assets
        .iter()
        .map(|a| {
            let mut pattern = a.asset_name.clone();
            if let Some(range) = version_range(a) {
                pattern.replace_range(range, "*");
            }
            AssetChoice {
                name: a.asset_name.clone(),
                pattern,
            }
        })
        .collect()
}

/// Ignore version, architecture aliases and ordinary Linux packaging suffixes,
/// retaining variant names such as cuda, musl, wayland, or publisher labels.
fn family(name: &str, version: &str) -> String {
    let mut name = name.to_ascii_lowercase();
    for suffix in [".zsync", ".appimage"] {
        if let Some(stem) = name.strip_suffix(suffix) {
            name = stem.into();
        }
    }
    let asset = Release {
        asset_name: name.clone(),
        version: version.to_ascii_lowercase(),
        ..Default::default()
    };
    if let Some(range) = version_range(&asset) {
        // An optional v prefix is part of the version, not the application's name.
        let start = if range.start > 0 && name.as_bytes()[range.start - 1] == b'v' {
            range.start - 1
        } else {
            range.start
        };
        name.replace_range(start..range.end, " ");
    }
    let tokens: Vec<_> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let mut out = String::new();
    let mut i = 0;
    while i < tokens.len() {
        if tokens[i] == "x86" && tokens.get(i + 1) == Some(&"64") {
            i += 2;
            continue;
        }
        if ![
            "linux", "gnu", "amd64", "x64", "aarch64", "arm64", "i386", "i686", "armv7", "armv6",
            "armhf", "riscv64",
        ]
        .contains(&tokens[i])
        {
            out.push_str(tokens[i]);
        }
        i += 1;
    }
    out
}

fn source_key(source: &UpdateSource) -> String {
    if source.kind == SourceKind::GitHub {
        super::github::repository_url(&source.url)
            .map(|u| u.to_string())
            .unwrap_or_else(|_| source.url.clone())
    } else {
        source.url.trim_end_matches('/').into()
    }
}

pub fn remember_asset(app: &mut AppRecord, release: &Release) {
    let Some(source) = app.source.as_ref().filter(|s| s.verified) else {
        return;
    };
    if !compatible(&release.asset_name, &app.metadata.architecture) {
        return;
    }
    let family = family(&release.asset_name, &release.version);
    if !family.is_empty() {
        app.asset_hint = Some(AssetHint {
            source_kind: source.kind.clone(),
            source_url: source_key(source),
            family,
        });
    }
}

fn matches_family(assets: &[Release], identity: &str) -> Vec<Release> {
    assets
        .iter()
        .filter(|a| !identity.is_empty() && family(&a.asset_name, &a.version) == identity)
        .cloned()
        .collect()
}

fn installed_match(assets: &[Release], app: &AppRecord) -> Option<Vec<Release>> {
    let version = app.metadata.version.as_deref().unwrap_or("");
    let filename = app.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut identities = vec![family(filename, version)];
    if let Some(text) = &app.metadata.embedded_desktop {
        let fields = crate::desktop::parse_entry(text);
        for key in ["X-AppImage-Name", "Name"] {
            if let Some(name) = fields.get(key) {
                identities.push(family(name, version));
            }
        }
    }
    identities.push(family(&app.metadata.name, version));
    identities.into_iter().find_map(|identity| {
        let found = matches_family(assets, &identity);
        (!found.is_empty()).then_some(found)
    })
}

pub fn choose(assets: Vec<Release>, source: &UpdateSource, arch: &str) -> Result<Release> {
    choose_for(assets, source, arch, None)
}

pub(crate) fn choose_for(
    assets: Vec<Release>,
    source: &UpdateSource,
    arch: &str,
    app: Option<&AppRecord>,
) -> Result<Release> {
    let compatible = assembled_assets(assets, arch, &source.asset_pattern)?;
    let mut assets: Vec<_> = compatible
        .iter()
        .filter(|r| glob(&source.asset_pattern, &r.asset_name))
        .cloned()
        .collect();
    if source.asset_pattern.is_empty()
        && !assets.is_empty()
        && let Some(app) = app
    {
        if let Some(hint) = app
            .asset_hint
            .as_ref()
            .filter(|h| h.source_kind == source.kind && h.source_url == source_key(source))
        {
            let found = matches_family(&assets, &hint.family);
            if found.is_empty() {
                return Err(AssetSelectionError {
                    choices: choices(&assets),
                    message: "The previously selected application variant is absent from this release. Select a file once to confirm the variant change; no pattern is required.".into(),
                }.into());
            }
            assets = found;
        } else if let Some(found) = installed_match(&assets, app) {
            assets = found;
        }
    }
    if !assets.is_empty() {
        let tags = [
            "x86_64", "amd64", "x64", "aarch64", "arm64", "i386", "i686", "armv7", "armhf",
            "armv6", "riscv64",
        ];
        if assets.iter().any(|a| {
            tags.iter()
                .any(|tag| a.asset_name.to_ascii_lowercase().contains(tag))
        }) {
            assets.retain(|a| {
                tags.iter()
                    .any(|tag| a.asset_name.to_ascii_lowercase().contains(tag))
            });
        }
        if assets
            .iter()
            .any(|a| a.asset_name.to_ascii_lowercase().ends_with(".appimage"))
        {
            assets.retain(|a| a.asset_name.to_ascii_lowercase().ends_with(".appimage"));
        }
        // A unique asset naming the published release version is preferable to
        // unversioned custom variants. Never override a manually chosen pattern.
        if source.asset_pattern.is_empty() && assets.len() > 1 {
            let versioned: Vec<_> = assets
                .iter()
                .filter(|a| version_range(a).is_some())
                .cloned()
                .collect();
            if versioned.len() == 1 {
                assets = versioned;
            }
        }
    }
    if assets.len() == 1 {
        return Ok(assets.remove(0));
    }
    let options = if assets.is_empty() {
        &compatible
    } else {
        &assets
    };
    let choices = choices(options);
    let message = if choices.is_empty() {
        format!(
            "This release has no compatible {arch} AppImage. Other package formats cannot replace an AppImage."
        )
    } else if assets.is_empty() {
        "The saved custom file rule matches no compatible file. Choose a release file in Edit source or use automatic matching; no pattern is required.".into()
    } else {
        format!(
            "This release has {} compatible AppImages. Choose a release file in Edit source once; the selection is remembered for future versions.",
            assets.len()
        )
    };
    Err(AssetSelectionError { choices, message }.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(pattern: &str) -> UpdateSource {
        UpdateSource {
            kind: crate::model::SourceKind::GitHub,
            url: "https://github.com/owner/App".into(),
            verified: true,
            asset_pattern: pattern.into(),
            version: None,
            checksum: None,
            release_tag: None,
            signing_fingerprint: None,
        }
    }
    fn release(name: &str, version: &str) -> Release {
        Release {
            asset_name: name.into(),
            url: format!("https://github.com/owner/App/releases/download/{version}/{name}"),
            version: version.into(),
            size: Some(10),
            ..Default::default()
        }
    }

    fn installed(filename: &str, name: &str) -> AppRecord {
        AppRecord {
            path: filename.into(),
            metadata: crate::model::Metadata {
                name: name.into(),
                version: Some("1.0".into()),
                architecture: "x86_64".into(),
                ..Default::default()
            },
            source: Some(source("")),
            ..Default::default()
        }
    }

    #[test]
    fn automatically_matches_the_installed_variant_without_a_pattern() {
        let app = installed("App-1.0-wayland-amd64.AppImage", "App");
        let assets = vec![
            release("App-2.0-x11-x86_64.AppImage", "v2.0"),
            release("App-2.0-wayland-x86_64.AppImage", "v2.0"),
            release("App-2.0-wayland-arm64.AppImage", "v2.0"),
        ];
        let chosen =
            choose_for(assets, app.source.as_ref().unwrap(), "x86_64", Some(&app)).unwrap();
        assert_eq!(chosen.asset_name, "App-2.0-wayland-x86_64.AppImage");
        assert!(app.source.unwrap().asset_pattern.is_empty());
    }

    #[test]
    fn embedded_metadata_matches_a_renamed_image() {
        let mut app = installed("renamed-by-user.AppImage", "Unavailable name");
        app.metadata.version = None;
        app.metadata.embedded_desktop =
            Some("[Desktop Entry]\nName=App CUDA\nExec=AppRun\n".into());
        let assets = vec![
            release("App-2.0-linux-x86_64.AppImage", "v2.0"),
            release("App-2.0-cuda-x86_64.AppImage", "v2.0"),
        ];
        assert_eq!(
            choose_for(assets, app.source.as_ref().unwrap(), "x86_64", Some(&app))
                .unwrap()
                .asset_name,
            "App-2.0-cuda-x86_64.AppImage"
        );
    }

    #[test]
    fn automatically_remembers_variant_across_restarts_versions_and_renames() {
        let mut app = installed("App-1.0-musl.AppImage", "App");
        let assets = vec![
            release("App-2.0-linux-x86_64.AppImage", "v2.0"),
            release("App-2.0-musl-x86_64.AppImage", "v2.0"),
        ];
        let chosen =
            choose_for(assets, app.source.as_ref().unwrap(), "x86_64", Some(&app)).unwrap();
        remember_asset(&mut app, &chosen);
        assert!(app.source.as_ref().unwrap().asset_pattern.is_empty());
        let mut restored: AppRecord =
            serde_json::from_slice(&serde_json::to_vec(&app).unwrap()).unwrap();
        restored.path = "App.AppImage".into(); // Stable generic path after an update.
        restored.release = None;
        restored.metadata.version = Some("2.0".into());
        let next = vec![
            release("App-3.0-x64.AppImage", "v3.0"),
            release("App-3.0-musl-amd64.AppImage", "v3.0"),
        ];
        assert_eq!(
            choose_for(
                next.clone(),
                restored.source.as_ref().unwrap(),
                "x86_64",
                Some(&restored)
            )
            .unwrap()
            .asset_name,
            "App-3.0-musl-amd64.AppImage"
        );
        // A preference from another repository must never influence this source.
        restored.source.as_mut().unwrap().url = "https://github.com/other/App".into();
        assert_eq!(
            choose_for(
                next,
                restored.source.as_ref().unwrap(),
                "x86_64",
                Some(&restored)
            )
            .unwrap()
            .asset_name,
            "App-3.0-x64.AppImage"
        );
    }

    #[test]
    fn never_silently_switches_variants_when_the_remembered_one_disappears() {
        let mut app = installed("App.AppImage", "App");
        remember_asset(&mut app, &release("App-1.0-cuda-x86_64.AppImage", "v1.0"));
        let error = choose_for(
            vec![release("App-2.0-x86_64.AppImage", "v2.0")],
            app.source.as_ref().unwrap(),
            "x86_64",
            Some(&app),
        )
        .unwrap_err();
        assert!(error.downcast_ref::<AssetSelectionError>().is_some());
        assert!(error.to_string().contains("variant is absent"));
    }

    #[test]
    fn generic_installed_name_automatically_prefers_the_main_unversioned_asset() {
        let app = installed("animoia.appimage", "Animoia");
        let assets = vec![
            release("animoia-linux.AppImage", "v2.0"),
            release("animoia-rossa.AppImage", "v2.0"),
            release("animoia-xcat-67.AppImage", "v2.0"),
        ];
        assert_eq!(
            choose_for(assets, app.source.as_ref().unwrap(), "x86_64", Some(&app))
                .unwrap()
                .asset_name,
            "animoia-linux.AppImage"
        );
    }

    #[test]
    fn animoia_prefers_the_versioned_linux_image_and_honors_custom_choices() {
        let assets = vec![
            release("animoia-rossa.AppImage", "v1.2.5"),
            release("animoia-1.2.5-linux.AppImage", "v1.2.5"),
            release("animoia-xcat-67.AppImage", "v1.2.5"),
        ];
        assert_eq!(
            choose(assets.clone(), &source(""), "x86_64")
                .unwrap()
                .asset_name,
            "animoia-1.2.5-linux.AppImage"
        );
        assert_eq!(
            choose(assets, &source("animoia-rossa.AppImage"), "x86_64")
                .unwrap()
                .asset_name,
            "animoia-rossa.AppImage"
        );
    }

    #[test]
    fn ambiguity_offers_a_saved_rule_that_follows_new_versions() {
        let assets = vec![
            release("App-1.2.3-x11-x86_64.AppImage", "v1.2.3"),
            release("App-1.2.3-wayland-x86_64.AppImage", "v1.2.3"),
        ];
        let error = choose(assets.clone(), &source(""), "x86_64").unwrap_err();
        let choices = &error.downcast_ref::<AssetSelectionError>().unwrap().choices;
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].pattern, "App-*-x11-x86_64.AppImage");
        let saved = source(&choices[0].pattern);
        for version in ["1.2.3", "2.0.0"] {
            let next = vec![
                release(&format!("App-{version}-x11-x86_64.AppImage"), version),
                release(&format!("App-{version}-wayland-x86_64.AppImage"), version),
            ];
            assert!(
                choose(next, &saved, "x86_64")
                    .unwrap()
                    .asset_name
                    .contains("-x11-")
            );
        }
        let mut app = crate::model::AppRecord::default();
        crate::providers::record_check_error(&mut app, &error);
        assert_eq!(
            app.update_state,
            crate::model::UpdateState::NeedsAssetSelection
        );
        assert_eq!(app.asset_choices.len(), 2);
        let restored: crate::model::AppRecord =
            serde_json::from_slice(&serde_json::to_vec(&app).unwrap()).unwrap();
        assert_eq!(restored.asset_choices[0].pattern, saved.asset_pattern);
        let error = choose(assets, &source("outdated-pattern.AppImage"), "x86_64").unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<AssetSelectionError>()
                .unwrap()
                .choices
                .len(),
            2
        );
    }

    #[test]
    fn version_matching_respects_boundaries_and_unknown_versions() {
        for name in [
            "App-11.2.AppImage",
            "App-1.20.AppImage",
            "App-1.2.3.AppImage",
            "App-build1.2.AppImage",
        ] {
            assert!(version_range(&release(name, "v1.2")).is_none(), "{name}");
        }
        for name in [
            "App-v1.2.AppImage",
            "App-1.2-linux.AppImage",
            "1.2.AppImage",
        ] {
            assert!(version_range(&release(name, "v1.2")).is_some(), "{name}");
        }
        assert!(version_range(&release("App-latest.AppImage", "latest")).is_none());
    }

    #[test]
    fn tuxscale_parts_form_one_ordered_compatible_asset() {
        let base = "TuxScale-2.0.1-x86_64.AppImage";
        let mut first = release(&format!("{base}.part00"), "v2.0.1");
        first.checksum = Some("a".repeat(64));
        first.checksum_kind = Some("sha256".into());
        let assets = vec![
            release(&format!("{base}.part01"), "v2.0.1"),
            first,
            release("TuxScale-2.0.1-aarch64.AppImage.part00", "v2.0.1"),
        ];
        let chosen = choose(assets, &source("TuxScale-*-x86_64.AppImage"), "x86_64").unwrap();
        assert_eq!(chosen.asset_name, base);
        assert_eq!(chosen.size, Some(20));
        assert_eq!(chosen.parts.len(), 2);
        assert!(chosen.parts[0].asset_name.ends_with(".part00"));
        assert!(chosen.parts[1].asset_name.ends_with(".part01"));
        assert_eq!(chosen.parts[0].checksum, Some("a".repeat(64)));
        assert!(chosen.checksum.is_none()); // Part hashes are never hashes of the whole image.
        assert!(chosen.url.ends_with(".part00"));
    }

    #[test]
    fn incomplete_or_duplicate_parts_are_rejected_and_whole_images_preferred() {
        let first = release("App-x86_64.AppImage.part00", "v1");
        for parts in [
            vec![first.clone()],
            vec![first.clone(), release("App-x86_64.AppImage.part02", "v1")],
            vec![first.clone(), first.clone()],
        ] {
            assert!(
                choose(parts, &source(""), "x86_64")
                    .unwrap_err()
                    .to_string()
                    .contains("Incomplete")
            );
        }
        let whole = release("App-x86_64.AppImage", "v1");
        assert!(
            choose(vec![whole, first], &source(""), "x86_64")
                .unwrap()
                .parts
                .is_empty()
        );
        let error = choose(
            vec![
                release("App-aarch64.AppImage", "v1"),
                release("App-x86_64.deb", "v1"),
            ],
            &source(""),
            "x86_64",
        )
        .unwrap_err();
        assert!(
            error
                .downcast_ref::<AssetSelectionError>()
                .unwrap()
                .choices
                .is_empty()
        );
    }
}
