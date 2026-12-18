use appvault::{
    catalog,
    model::{AppRecord, Metadata, SourceKind, UpdateSource},
    storage,
};

fn feed() -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"version":1,"items":[
        {"name":"Example_App","description":"<p>Edit <b>pictures</b> locally.</p>","categories":["Graphics"],
         "authors":[{"name":"Example Publisher"}],"icons":["Example_App/icons/icon.png"],
         "links":[{"type":"GitHub","url":"publisher/editor"},{"type":"Download","url":"https://github.com/publisher/editor/releases"}]},
        {"name":"Direct_App","description":null,"categories":["Utility"],"authors":null,"icons":null,
         "links":[{"type":"Download","url":"https://example.org/Direct-1.0-x86_64.AppImage"}]},
        {"name":"Missing","categories":[],"links":null,"icons":null},
        {"name":"HTTP_only","categories":[],"links":[{"type":"Download","url":"http://example.org/App.AppImage"}]},
        {"name":"External_icon","categories":[],"icons":["https://unrelated.example/icon.png"]},
        {"name":"Tagged_download","categories":[],"links":[{"type":"Download","url":"https://github.com/publisher/tagged/releases/download/v1/Tagged.AppImage"}]},
        {"name":"GitLab_App","categories":[],"links":[{"type":"GitLab","url":"publisher/project"}]}
    ]})).unwrap()
}

#[test]
fn parses_real_catalog_shapes_without_inventing_sources_or_executing_html() {
    let catalog = catalog::parse(&feed(), 123).unwrap();
    let editor = catalog
        .entries
        .iter()
        .find(|e| e.name == "Example App")
        .unwrap();
    assert_eq!(editor.description, "Edit pictures locally.");
    assert_eq!(
        editor.source.as_ref().unwrap().url,
        "https://github.com/publisher/editor"
    );
    assert!(!editor.source.as_ref().unwrap().verified);
    assert_eq!(
        editor.icon.as_deref(),
        Some("https://appimage.github.io/database/Example_App/icons/icon.png")
    );
    assert_eq!(catalog.matching("pictures", "Graphics").len(), 1);
    assert_eq!(catalog.matching("example publisher", "").len(), 1);
    assert!(catalog.matching("pictures", "Utility").is_empty());
    assert_eq!(catalog.categories(), vec!["Graphics", "Utility"]);
    for name in ["Missing", "HTTP only", "External icon"] {
        assert!(
            catalog
                .entries
                .iter()
                .find(|e| e.name == name)
                .unwrap()
                .source
                .is_none()
        );
    }
    assert!(
        catalog
            .entries
            .iter()
            .find(|e| e.name == "External icon")
            .unwrap()
            .icon
            .is_none()
    );
    let tagged = catalog
        .entries
        .iter()
        .find(|e| e.name == "Tagged download")
        .unwrap()
        .source
        .as_ref()
        .unwrap();
    assert_eq!(tagged.kind, SourceKind::GitHub);
    assert_eq!(tagged.url, "https://github.com/publisher/tagged");
    let gitlab = catalog
        .entries
        .iter()
        .find(|e| e.name == "GitLab App")
        .unwrap()
        .source
        .as_ref()
        .unwrap();
    assert_eq!(gitlab.kind, SourceKind::GitLab);
    assert_eq!(gitlab.url, "https://gitlab.com/publisher/project");
}

#[test]
fn screenshots_are_bounded_catalog_urls_and_old_caches_remain_readable() {
    let data = serde_json::to_vec(&serde_json::json!({"version":1,"items":[
        {"name":"Gallery","screenshots":["Gallery/screenshot.png", "http://appimage.github.io/unsafe.png", "https://other.example/image.png", "Gallery/second.png", "Gallery/ignored.png"]},
        {"name":"No Images","screenshots":null}
    ]})).unwrap();
    let catalog = catalog::parse(&data, 123).unwrap();
    assert_eq!(
        catalog.entries[0].screenshots,
        vec![
            "https://appimage.github.io/database/Gallery/screenshot.png",
            "https://appimage.github.io/database/Gallery/second.png",
        ]
    );
    assert!(catalog.entries[1].screenshots.is_empty());
    let mut legacy = serde_json::to_value(&catalog).unwrap();
    legacy["schema"] = 1.into();
    for entry in legacy["entries"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("screenshots");
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("catalog.json");
    storage::atomic_json(&path, &legacy).unwrap();
    let restored = catalog::read_cache(&path).unwrap().unwrap();
    assert_eq!(restored.fetched_at, 0);
    assert_eq!(restored.entries.len(), 2);
    assert!(restored.entries.iter().all(|e| e.screenshots.is_empty()));
    storage::atomic_json(&path, &catalog).unwrap();
    let restored = catalog::read_cache(&path).unwrap().unwrap();
    assert_eq!(restored.fetched_at, 123);
    assert_eq!(
        restored.entries[0].screenshots,
        catalog.entries[0].screenshots
    );
}

#[test]
fn resolves_feed_icons_from_the_database_and_repairs_old_absolute_urls() {
    let relative = "007-NightFire-Remastered/icons/256x256/nightfire-launcher.png";
    let expected = format!("https://appimage.github.io/database/{relative}");
    for value in [
        relative.to_owned(),
        format!("/{relative}"),
        format!("database/{relative}"),
        format!("https://appimage.github.io/{relative}"),
        expected.clone(),
    ] {
        assert_eq!(catalog::icon_url(&value).unwrap(), expected);
    }
}

#[test]
fn existing_catalog_caches_get_correct_icon_urls_without_a_network_refresh() {
    let catalog = catalog::parse(&feed(), 123).unwrap();
    let mut legacy = serde_json::to_value(catalog).unwrap();
    let editor = legacy["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["name"] == "Example App")
        .unwrap();
    editor["icon"] = serde_json::json!("https://appimage.github.io/Example_App/icons/icon.png");
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("catalog.json");
    storage::atomic_json(&path, &legacy).unwrap();
    let restored = catalog::read_cache(&path).unwrap().unwrap();
    let editor = restored
        .entries
        .iter()
        .find(|entry| entry.name == "Example App")
        .unwrap();
    assert_eq!(
        editor.icon.as_deref(),
        Some("https://appimage.github.io/database/Example_App/icons/icon.png")
    );
    assert_eq!(restored.fetched_at, 123);
}

#[test]
fn cached_catalog_rebuilds_search_and_installed_identity_indices() {
    let catalog = catalog::parse(&feed(), 123).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("catalog.json");
    assert!(catalog::read_cache(&path).unwrap().is_none());
    storage::atomic_json(&path, &catalog).unwrap();
    let restored = catalog::read_cache(&path).unwrap().unwrap();
    assert_eq!(restored.fetched_at, 123);
    assert_eq!(restored.matching("pictures", "Graphics").len(), 1);
    let entry = restored
        .entries
        .iter()
        .find(|e| e.name == "Example App")
        .unwrap();
    let mut app = AppRecord {
        metadata: Metadata {
            name: entry.name.clone(),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(
        restored
            .installed_ids(std::slice::from_ref(&app))
            .is_empty()
    );
    app.source = entry.source.clone();
    assert!(
        restored
            .installed_ids(std::slice::from_ref(&app))
            .contains(&entry.id)
    );
    app.source.as_mut().unwrap().url = "https://github.com/unrelated/repository".into();
    assert!(
        restored
            .installed_ids(std::slice::from_ref(&app))
            .is_empty()
    );
    std::fs::write(&path, "invalid JSON").unwrap();
    assert!(catalog::read_cache(&path).is_err());
}

#[test]
fn shared_repositories_do_not_mark_every_application_as_installed() {
    let data = serde_json::to_vec(&serde_json::json!({"version":1,"items":[
        {"name":"Editor","categories":[],"links":[{"type":"GitHub","url":"publisher/suite"}]},
        {"name":"Player","categories":[],"links":[{"type":"GitHub","url":"publisher/suite"}]}
    ]}))
    .unwrap();
    let catalog = catalog::parse(&data, 1).unwrap();
    let editor = catalog.entries.iter().find(|e| e.name == "Editor").unwrap();
    let app = AppRecord {
        source: editor.source.clone(),
        metadata: Metadata {
            name: "Editor".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let installed = catalog.installed_ids(&[app]);
    assert_eq!(installed.len(), 1);
    assert!(installed.contains(&editor.id));
}

#[test]
fn rejects_malformed_feeds_and_unsafe_icon_urls() {
    for data in [
        b"invalid".as_slice(),
        br#"{"version":2,"items":[]}"#,
        br#"{"version":1,"expired":true,"items":[]}"#,
    ] {
        assert!(catalog::parse(data, 1).is_err());
    }
    assert!(catalog::parse(&vec![b' '; catalog::MAX_BYTES + 1], 1).is_err());
    for url in [
        "http://appimage.github.io/icon.png",
        "https://unrelated.example/icon.png",
        "file:///etc/passwd",
        "https://user:secret@appimage.github.io/icon.png",
    ] {
        assert!(catalog::icon_url(url).is_err());
    }
}

#[test]
fn source_normalization_requires_supported_https_publishers() {
    let direct = UpdateSource {
        kind: SourceKind::Direct,
        url: "https://example.org/App.AppImage".into(),
        verified: true,
        asset_pattern: String::new(),
        version: None,
        checksum: None,
        release_tag: None,
        signing_fingerprint: None,
    };
    assert!(appvault::installer::normalize_source(direct.clone()).is_ok());
    let insecure = UpdateSource {
        url: "http://example.org/App.AppImage".into(),
        ..direct.clone()
    };
    assert!(appvault::installer::normalize_source(insecure).is_err());
    let unsupported = UpdateSource {
        kind: SourceKind::Zsync,
        ..direct
    };
    assert!(appvault::installer::normalize_source(unsupported).is_err());
}
