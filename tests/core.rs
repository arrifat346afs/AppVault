mod common;
use appvault::{appimage, desktop, metadata, model::*, providers, scanner, updater};
use common::*;
use std::{fs, io::Write, os::unix::fs::PermissionsExt};

#[test]
fn automatic_asset_hint_survives_a_forced_refresh_but_not_external_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("App.AppImage");
    fixture(&path, Some("1.0"), 62);
    let mut app = record(&path);
    app.source = Some(source());
    providers::remember_asset(
        &mut app,
        &Release {
            asset_name: "App-1.0-musl-x86_64.AppImage".into(),
            version: "1.0".into(),
            ..Default::default()
        },
    );
    assert!(app.asset_hint.is_some());
    let config = appvault::config::Config {
        directory: tmp.path().into(),
        auto_integrate: false,
        ..Default::default()
    };
    let refreshed = scanner::scan(&config, &[app], &tmp.path().join("cache"), true).unwrap();
    assert_eq!(
        refreshed.apps[0].asset_hint.as_ref().unwrap().family,
        "appmusl"
    );
    fixture(&path, Some("2.0.12345"), 62);
    let replaced =
        scanner::scan(&config, &refreshed.apps, &tmp.path().join("cache"), false).unwrap();
    assert!(replaced.apps[0].asset_hint.is_none());
}

#[test]
fn validates_real_payload_and_reads_only_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Fixture App.ApPiMaGe");
    fixture(&path, Some("1.2.3"), 62);
    let before = fs::read(&path).unwrap();
    let m = metadata::inspect(&path, &tmp.path().join("cache"), "sample").unwrap();
    assert_eq!(m.name, "Fixture App");
    assert_eq!(m.version.as_deref(), Some("1.2.3"));
    assert_eq!(m.architecture, "x86_64");
    assert_eq!(m.license.as_deref(), Some("MIT"));
    assert!(m.icon.unwrap().exists());
    assert!(m.update_info.unwrap().starts_with("zsync|"));
    assert_eq!(fs::read(&path).unwrap(), before);
    let mut bad = before.clone();
    bad[352] = 0;
    fs::write(&path, bad).unwrap();
    assert!(appimage::validate(&path).is_err());
}
#[test]
fn missing_version_is_unknown_not_appstream_history() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("NoVersion.AppImage");
    fixture(&p, None, 62);
    let m = metadata::inspect(&p, tmp.path(), "icon").unwrap();
    assert_eq!(m.version, None);
}
#[test]
fn uses_filename_versions_only_when_embedded_versions_are_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("TuxScale-2.0.3-x86_64.AppImage");
    fixture(&path, None, 62);
    let m = metadata::inspect(&path, tmp.path(), "tuxscale").unwrap();
    assert_eq!(m.version.as_deref(), Some("2.0.3"));
    assert!(m.version_from_filename);
    assert!(m.warnings.iter().any(|s| s.contains("filename")));
    fixture(&path, Some("3.0.0"), 62);
    let m = metadata::inspect(&path, tmp.path(), "tuxscale").unwrap();
    assert_eq!(m.version.as_deref(), Some("3.0.0"));
    assert!(!m.version_from_filename);
}
#[test]
fn upgrades_cached_missing_versions_and_preserves_managed_versions_on_refresh() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("TuxScale-2.0.3-x86_64.AppImage");
    fixture(&path, None, 62);
    let mut cached = record(&path);
    cached.source = Some(source());
    cached.metadata.version = None; // A record saved by the previous metadata reader.
    cached.metadata.version_from_filename = false;
    cached.update_state = UpdateState::UnknownVersion;
    cached.release = Some(Release {
        version: "v2.0.3".into(),
        ..Default::default()
    });
    let config = appvault::config::Config {
        directory: tmp.path().into(),
        auto_integrate: false,
        ..Default::default()
    };
    let mut scan = scanner::scan(&config, &[cached], &tmp.path().join("cache"), false).unwrap();
    assert_eq!(scan.apps[0].metadata.version.as_deref(), Some("2.0.3"));
    assert_eq!(scan.apps[0].update_state, UpdateState::UpToDate);
    // Updates retain the original filename, so it must not override a newer installed release.
    metadata::set_release_version(&mut scan.apps[0].metadata, "3.0.0".into());
    let scan = scanner::scan(&config, &scan.apps, &tmp.path().join("cache"), true).unwrap();
    assert_eq!(scan.apps[0].metadata.version.as_deref(), Some("3.0.0"));
    assert!(!scan.apps[0].metadata.version_from_filename);
}
#[test]
fn rescan_restores_evicted_icons_without_invalidating_update_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let icons = tmp.path().join("icons");
    let config = appvault::config::Config {
        directory: tmp.path().into(),
        auto_integrate: false,
        ..Default::default()
    };
    fixture(&tmp.path().join("A.AppImage"), None, 62);
    fixture(&tmp.path().join("B.AppImage"), None, 62);
    let mut apps = scanner::scan(&config, &[], &icons, false).unwrap().apps;
    let missing = apps[0].metadata.icon.clone().unwrap();
    let expected = fs::read(&missing).unwrap();
    fs::remove_file(&missing).unwrap();
    let retained = apps[1].metadata.icon.clone().unwrap();
    let modified = std::time::UNIX_EPOCH;
    fs::File::open(&retained)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    apps[0].source = Some(source());
    metadata::set_release_version(&mut apps[0].metadata, "1.5".into());
    apps[0].update_state = UpdateState::Available;
    apps[0].checked_at = Some(123);
    apps[0].release = Some(Release {
        version: "2.0".into(),
        ..Default::default()
    });

    let scan = scanner::scan(&config, &apps, &icons, false).unwrap();
    let repaired = &scan.apps[0];
    assert_eq!(
        fs::read(repaired.metadata.icon.as_ref().unwrap()).unwrap(),
        expected
    );
    assert_eq!(
        fs::metadata(retained).unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(repaired.metadata.version.as_deref(), Some("1.5"));
    assert_eq!(repaired.update_state, UpdateState::Available);
    assert_eq!(repaired.checked_at, Some(123));
    assert_eq!(repaired.release.as_ref().unwrap().version, "2.0");
}

#[test]
fn scanner_is_shallow_case_insensitive_and_read_only() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("apps");
    fs::create_dir(&dir).unwrap();
    let p = dir.join("App With Spaces.aPpImAgE");
    fixture(&p, Some("1"), 62);
    for sub in ["appman", "descify", "nested"] {
        fs::create_dir(dir.join(sub)).unwrap();
        fixture(&dir.join(sub).join("Hidden.AppImage"), Some("3"), 62);
    }
    fs::create_dir(dir.join("Directory.AppImage")).unwrap();
    fs::write(dir.join("Fake.AppImage"), b"not an ELF").unwrap();
    let cfg = appvault::config::Config {
        directory: dir.clone(),
        auto_integrate: false,
        ..Default::default()
    };
    let before = fs::read(&p).unwrap();
    let permissions = fs::metadata(&p).unwrap().permissions().mode();
    let result = scanner::scan(&cfg, &[], &tmp.path().join("cache"), false).unwrap();
    assert_eq!(result.apps.len(), 1);
    assert_eq!(result.warnings.len(), 1);
    assert_eq!(result.apps[0].path, p);
    assert_eq!(fs::read(&p).unwrap(), before);
    assert_eq!(fs::metadata(&p).unwrap().permissions().mode(), permissions);
    let new = dir.join("Renamed.AppImage");
    fs::rename(&p, &new).unwrap();
    let next = scanner::scan(&cfg, &result.apps, tmp.path(), false).unwrap();
    assert_eq!(next.apps.len(), 1);
    assert_eq!(next.apps[0].id, result.apps[0].id);
    assert_eq!(next.apps[0].path, new);
    fs::remove_file(new).unwrap();
    assert!(
        scanner::scan(&cfg, &next.apps, tmp.path(), false)
            .unwrap()
            .apps
            .is_empty()
    );
}
#[test]
fn desktop_exec_matching_handles_quotes_wrappers_symlinks_and_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("A $tricky `name` \\ 100%.AppImage");
    fixture(&path, None, 62);
    let quoted = desktop::quoted_exec(&path).unwrap();
    assert_eq!(
        desktop::exec_tokens(&quoted).unwrap(),
        vec![path.to_str().unwrap()]
    );
    assert!(desktop::references(
        &format!("[Desktop Entry]\nExec=env FOO=bar {quoted} %U\n"),
        &path
    ));
    assert!(desktop::references(
        &format!("[Desktop Entry]\nTryExec={}\n", path.display()),
        &path
    ));
    assert!(!desktop::references(
        &format!("[Desktop Entry]\nName=Fixture App\nExec=echo {quoted}\n"),
        &path
    ));
    assert!(!desktop::references(
        &format!("[Desktop Entry]\nExec=sh -c {quoted}\n"),
        &path
    ));
    let link = tmp.path().join("alias.AppImage");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(desktop::references(
        &format!(
            "[Desktop Entry]\nExec={} %f\n",
            desktop::quoted_exec(&link).unwrap()
        ),
        &path
    ));
    assert_eq!(desktop::exec_tokens("\"unterminated"), None);
    assert!(!desktop::references(
        &format!("[Desktop Entry]\nExec=unknown-wrapper {quoted}\n"),
        &path
    ));
}
#[test]
fn safe_updates_preserve_path_permissions_and_original_on_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Original name.AppImage");
    fixture(&path, Some("1.0"), 62);
    let app = record(&path);
    let original = fs::read(&path).unwrap();
    let mut bad = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    bad.write_all(b"HTML error page").unwrap();
    assert!(updater::install_validated(&app, bad, 2).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    let wrong = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    fixture(wrong.path(), Some("2"), 183);
    assert!(updater::install_validated(&app, wrong, 2).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    let good = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    fixture(good.path(), Some("2.0"), 62);
    let backup = updater::install_validated(&app, good, 2).unwrap();
    assert_eq!(fs::read(backup).unwrap(), original);
    assert_eq!(record(&path).metadata.version.as_deref(), Some("2.0"));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o751
    );
    let stale = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    fixture(stale.path(), Some("3"), 62);
    assert!(updater::install_validated(&app, stale, 2).is_err());
}
#[test]
fn symlinks_and_hardlinks_are_never_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("Original.AppImage");
    fixture(&p, Some("1"), 62);
    let link = tmp.path().join("Linked.AppImage");
    std::os::unix::fs::symlink(&p, &link).unwrap();
    let stage = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    fixture(stage.path(), Some("2"), 62);
    assert!(updater::install_validated(&record(&link), stage, 1).is_err());
    fs::hard_link(&p, tmp.path().join("Hardlink.AppImage")).unwrap();
    let stage = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    fixture(stage.path(), Some("2"), 62);
    assert!(updater::install_validated(&record(&p), stage, 1).is_err());
}
#[test]
fn providers_require_evidence_and_disambiguate_architectures() {
    assert!(
        providers::discover(&Metadata {
            name: "Firefox".into(),
            ..Default::default()
        })
        .is_none()
    );
    let m = Metadata {
        update_info: Some("gh-releases-zsync|owner|repository|latest|*.AppImage.zsync".into()),
        ..Default::default()
    };
    let s = providers::discover(&m).unwrap();
    assert!(!s.verified);
    assert_eq!(s.url, "https://github.com/owner/repository");
    assert!(providers::compatible("App-x86_64.AppImage", "x86_64"));
    assert!(!providers::compatible("App-aarch64.AppImage", "x86_64"));
    assert!(!providers::compatible("App-x86_64.zip", "x86_64"));
    let assets = vec![
        Release {
            asset_name: "App-aarch64.AppImage".into(),
            ..Default::default()
        },
        Release {
            asset_name: "App-x86_64.AppImage".into(),
            ..Default::default()
        },
    ];
    assert_eq!(
        providers::choose(assets, &source(), "x86_64")
            .unwrap()
            .asset_name,
        "App-x86_64.AppImage"
    );
    let assets = vec![
        Release {
            asset_name: "App.AppImage".into(),
            ..Default::default()
        },
        Release {
            asset_name: "Other.AppImage".into(),
            ..Default::default()
        },
    ];
    assert!(providers::choose(assets, &source(), "x86_64").is_err());
    assert!(providers::https("http://example.org/app.AppImage").is_err());
    assert!(providers::https("https://user:pass@example.org/app").is_err());
}

#[test]
fn github_source_accepts_repository_and_releases_landing_pages() {
    for value in [
        "https://github.com/jub0t/Concat",
        "https://github.com/jub0t/Concat/",
        "https://github.com/jub0t/Concat/releases",
        "https://github.com/jub0t/Concat/releases/latest?utm_source=test#assets",
        "https://github.com/jub0t/Concat.git",
    ] {
        assert_eq!(
            providers::github::repository_url(value).unwrap().as_str(),
            "https://github.com/jub0t/Concat"
        );
    }
    for value in [
        "http://github.com/owner/repo",
        "https://example.org/owner/repo",
        "https://github.com/owner/repo/releases/download/v1/App.AppImage",
        "https://github.com/owner/repo/releases/tag/v1",
    ] {
        assert!(providers::github::repository_url(value).is_err());
    }
}

#[tokio::test]
async fn persisted_cooldown_blocks_checks_without_contacting_the_server() {
    let retry_at = updater::now() + 3600;
    let mut app = AppRecord {
        source: Some(UpdateSource {
            kind: SourceKind::GitLab,
            url: "https://gitlab.example.org/owner/repo".into(),
            ..source()
        }),
        retry_after: Some(retry_at),
        ..Default::default()
    };
    // Every network connection would fail immediately through this test proxy.
    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all("http://127.0.0.1:1").unwrap())
        .build()
        .unwrap();
    providers::check(&client, &mut app, false).await;
    assert_eq!(app.update_state, UpdateState::RateLimited);
    assert_eq!(app.retry_after, Some(retry_at));
    assert!(
        app.error
            .as_deref()
            .unwrap()
            .contains("gitlab.example.org rate limit")
    );
    assert!(app.checked_at.is_none());
    assert!(providers::ensure_retry_allowed(&app).is_err());
    let json = serde_json::to_vec(&app).unwrap();
    let restored: AppRecord = serde_json::from_slice(&json).unwrap();
    assert_eq!(restored.retry_after, Some(retry_at));
}
#[test]
fn version_comparison_handles_dates_and_non_semver() {
    use std::cmp::Ordering::*;
    assert_eq!(providers::compare_versions("v2.10", "2.9"), Some(Greater));
    assert_eq!(
        providers::compare_versions("2026.12.13", "2026.9.1"),
        Some(Greater)
    );
    assert_eq!(providers::compare_versions("rolling", "unknown"), None);
    assert_eq!(
        providers::compare_versions("0.4.31-1", "0.4.31+1"),
        Some(Equal)
    );
    assert_eq!(
        providers::compare_versions("0.4.31-2", "0.4.31+1"),
        Some(Greater)
    );
    assert_eq!(
        providers::compare_versions("1.0.0-rc1", "1.0.0"),
        Some(Less)
    );
}

#[tokio::test]
async fn manual_download_urls_need_neither_a_filename_nor_a_version() {
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let s = UpdateSource {
        url: tls_server("200 OK", vec![], None)
            .replace("Fixture-x86_64.AppImage", "download?platform=linux"),
        version: None,
        ..source()
    };
    let release = providers::resolve(&client, &s, "x86_64", false)
        .await
        .unwrap();
    assert_eq!(release.url, s.url);
    assert!(release.version.is_empty());
    let mut app = AppRecord {
        source: Some(s),
        metadata: Metadata {
            architecture: "x86_64".into(),
            version: Some("1.0".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    providers::check(&client, &mut app, false).await;
    assert_eq!(app.update_state, UpdateState::UnknownVersion);
    assert!(app.release.is_some()); // Available to the explicit manual action, never Update All.
    let wrong = UpdateSource {
        url: "https://example.org/App-aarch64.AppImage".into(),
        ..source()
    };
    assert!(
        providers::resolve(&client, &wrong, "x86_64", false)
            .await
            .is_err()
    );
    let unconfirmed = UpdateSource {
        verified: false,
        ..source()
    };
    assert!(
        providers::resolve(&client, &unconfirmed, "x86_64", false)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn direct_update_checks_read_redirected_publisher_versions_without_a_download() {
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    for (filename, state, header_filename) in [
        (
            "LM-Studio-0.4.31-1-x64.AppImage",
            UpdateState::UpToDate,
            false,
        ),
        (
            "LM-Studio-0.4.32-1-x64.AppImage",
            UpdateState::Available,
            true,
        ),
    ] {
        let headers = if header_filename {
            format!(
                "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{filename}\"\r\n"
            )
        } else {
            "Content-Type: application/octet-stream\r\n".into()
        };
        let mut asset = tls_headers_server("200 OK", vec![], Some(1_108_364_928), &headers);
        if !header_filename {
            asset = asset.replace("Fixture-x86_64.AppImage", filename);
        }
        let endpoint =
            tls_headers_server("302 Found", vec![], None, &format!("Location: {asset}\r\n"));
        let mut app = AppRecord {
            source: Some(UpdateSource {
                url: endpoint.clone(),
                version: None,
                ..source()
            }),
            metadata: Metadata {
                version: Some("0.4.31+1".into()),
                architecture: "x86_64".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        providers::check(&client, &mut app, false).await;
        assert_eq!(app.update_state, state, "{:?}", app.error);
        assert_eq!(app.release.as_ref().unwrap().asset_name, filename);
        assert_eq!(app.release.as_ref().unwrap().size, Some(1_108_364_928));
        assert_eq!(app.source.as_ref().unwrap().url, endpoint); // Keep the dynamic URL, not the resolved version.
        assert_eq!(app.metadata.version.as_deref(), Some("0.4.31+1"));
    }
}
#[test]
fn zsync_and_appstream_have_bounded_verified_assets() {
    let header=b"zsync: 0.6.2\nFilename: Test-2.0-x86_64.AppImage\nURL: Test-2.0-x86_64.AppImage\nSHA-1: 0123456789012345678901234567890123456789\nLength: 1000\n\nBINARY";
    let r = providers::zsync::parse_control(header, "https://example.org/latest.zsync", "x86_64")
        .unwrap();
    assert_eq!(r.version, "2.0");
    assert_eq!(r.url, "https://example.org/Test-2.0-x86_64.AppImage");
    assert!(
        providers::zsync::parse_control(header, "https://example.org/latest.zsync", "aarch64")
            .is_err()
    );
    let xml=br#"<component><releases><release version="2.1" type="stable"><artifacts><artifact platform="x86_64-linux-gnu"><location>https://example.org/App-x86_64.AppImage</location><checksum type="sha256">abcd</checksum></artifact></artifacts></release></releases></component>"#;
    assert_eq!(
        providers::appstream::parse_releases(xml, &source(), "x86_64", false)
            .unwrap()
            .version,
        "2.1"
    );
}

#[test]
fn checksums_signatures_and_release_tags_remain_pinned() {
    let hash = "ab".repeat(32);
    assert_eq!(
        providers::github::checksum_manifest(
            &format!("{hash}  My App.AppImage\n"),
            "My App.AppImage"
        ),
        Some(hash)
    );
    assert!(
        providers::github::checksum_manifest(
            &format!("{}  Other.AppImage", "ab".repeat(32)),
            "My App.AppImage"
        )
        .is_none()
    );
    let fingerprint = "0123456789012345678901234567890123456789";
    let status = format!(
        "[GNUPG:] VALIDSIG {fingerprint} 2026-12-13 0 0 4 0 22 8 00 {fingerprint}\n[GNUPG:] TRUST_UNDEFINED 0 pgp\n"
    );
    assert!(updater::signature_status_trusted(
        &status,
        Some(fingerprint)
    ));
    assert!(!updater::signature_status_trusted(&status, None));
    assert!(!updater::signature_status_trusted(
        &status,
        Some("0000000000000000000000000000000000000000")
    ));
    assert!(updater::signature_status_trusted(
        &status.replace("TRUST_UNDEFINED", "TRUST_FULLY"),
        None
    ));
    let metadata = Metadata {
        update_info: Some("gh-releases-zsync|owner|repo|v2.0|*.AppImage.zsync".into()),
        ..Default::default()
    };
    assert_eq!(
        providers::discover(&metadata)
            .unwrap()
            .release_tag
            .as_deref(),
        Some("v2.0")
    );
}

#[test]
fn appstream_keeps_architecture_and_checksum_from_the_same_artifact() {
    let xml=br#"<component><releases><release version="2.1"><artifacts><artifact platform="x86_64-linux-gnu"><location>https://example.org/App-x86_64.AppImage</location><checksum type="sha256">aaaa</checksum></artifact><artifact platform="aarch64-linux-gnu"><location>https://example.org/App-aarch64.AppImage</location><checksum type="sha256">bbbb</checksum></artifact></artifacts></release></releases></component>"#;
    let r = providers::appstream::parse_releases(xml, &source(), "x86_64", false).unwrap();
    assert!(r.url.contains("x86_64"));
    assert_eq!(r.checksum.as_deref(), Some("aaaa"));
    let multi = String::from_utf8(xml.to_vec()).unwrap().replace(
        "</component>",
        "</component><component><name>Other</name></component>",
    );
    assert!(
        providers::appstream::parse_releases(
            format!("<components>{multi}</components>").as_bytes(),
            &source(),
            "x86_64",
            false
        )
        .is_err()
    );
}

#[test]
fn legacy_images_and_malformed_headers_fail_gracefully() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("Legacy.AppImage");
    fixture(&p, None, 62);
    let mut data = fs::read(&p).unwrap();
    data.resize(32774, 0);
    data[10] = 1;
    data[32769..32774].copy_from_slice(b"CD001");
    fs::write(&p, &data).unwrap();
    let m = metadata::inspect(&p, tmp.path(), "legacy").unwrap();
    assert_eq!(m.format, 1);
    assert!(!m.warnings.is_empty());
    for length in [0, 1, 10, 63] {
        fs::write(&p, &data[..length]).unwrap();
        assert!(appimage::validate(&p).is_err());
    }
    data[10] = 2;
    data[40..48].copy_from_slice(&u64::MAX.to_le_bytes());
    fs::write(&p, data).unwrap();
    assert!(appimage::validate(&p).is_err());
}
#[test]
fn settings_and_storage_fail_closed_on_malformed_data() {
    let mut cfg = appvault::config::Config::default();
    assert!(cfg.auto_integrate);
    assert!(cfg.auto_discover);
    assert!(!cfg.auto_install);
    cfg.directory = "relative".into();
    assert!(cfg.validate().is_err());
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("db.json");
    fs::write(&p, b"broken").unwrap();
    assert!(appvault::storage::Database::load(&p).is_err());
    assert_eq!(fs::read(&p).unwrap(), b"broken");
}
#[test]
fn filesystem_monitor_is_nonrecursive_and_debounced() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("nested")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let join = scanner::watch(
        tmp.path(),
        move || {
            let _ = tx.send(());
        },
        stop.clone(),
    )
    .unwrap();
    fs::write(tmp.path().join("nested/hidden.AppImage"), b"hidden").unwrap();
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(900))
            .is_err()
    );
    for i in 0..10 {
        fs::write(tmp.path().join("New.AppImage"), [i]).unwrap();
    }
    rx.recv_timeout(std::time::Duration::from_secs(4)).unwrap();
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(900))
            .is_err()
    );
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    join.join().unwrap();
}

#[test]
fn github_api_cooldown_allows_release_page_lookup_without_retrying_api() {
    let retry_at = updater::now() + 3600;
    let app = AppRecord {
        source: Some(UpdateSource {
            kind: SourceKind::GitHub,
            url: "https://github.com/owner/repo".into(),
            ..source()
        }),
        retry_after: Some(retry_at),
        retry_host: Some("api.github.com".into()),
        ..Default::default()
    };
    assert!(providers::retry_ready(&app, updater::now()));
    assert!(providers::ensure_retry_allowed(&app).is_ok());
    assert!(providers::rate_limit::ensure_ready("api.github.com").is_err());
    assert!(providers::rate_limit::ensure_ready("github.com").is_ok());
}
