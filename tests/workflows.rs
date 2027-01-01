mod common;
use appvault::{config::Config, desktop, model::*, providers, scanner, updater};
use common::*;
use std::{
    fs,
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

// Environment isolation is process-based: no test mutates HOME/XDG in a process
// that may have concurrent test threads or background readers.
#[test]
fn isolated_workflows() {
    let tmp = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sandbox_workflows", "--nocapture"])
        .env("APPVAULT_TEST_SANDBOX", tmp.path())
        .env("HOME", tmp.path())
        .env("XDG_DATA_HOME", tmp.path().join("data"))
        .env("XDG_CONFIG_HOME", tmp.path().join("config"))
        .env("XDG_CACHE_HOME", tmp.path().join("cache"))
        .env("XDG_DATA_DIRS", tmp.path().join("system"))
        .env("GNUPGHOME", tmp.path().join("gnupg"))
        .status()
        .unwrap();
    assert!(status.success());
}
#[test]
fn sandbox_workflows() {
    let Some(root) = std::env::var_os("APPVAULT_TEST_SANDBOX").map(std::path::PathBuf::from) else {
        return;
    };
    let apps = root.join("Applications");
    fs::create_dir(&apps).unwrap();
    let p = apps.join("Fixture App.AppImage");
    fixture(&p, Some("1.0"), 62);
    let app = record(&p);
    let cfg = Config {
        directory: apps.clone(),
        auto_integrate: true,
        auto_check: false,
        ..Default::default()
    };
    let entries = appvault::config::data_home().join("applications");
    fs::create_dir_all(&entries).unwrap();
    let external = entries.join("another-manager.desktop");
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Unrelated Display Name\nExec=env TEST=1 {} %U\n",
        desktop::quoted_exec(&p).unwrap()
    );
    fs::write(&external, &entry).unwrap();
    let scan = scanner::scan(&cfg, &[], &root.join("icons"), false).unwrap();
    assert_eq!(scan.apps.len(), 1);
    let mut legacy = scan.apps[0].clone();
    legacy.metadata.name = p.file_stem().unwrap().to_string_lossy().into_owned();
    legacy.metadata.name_from_filename = false;
    legacy.metadata.embedded_desktop = None;
    let refreshed = scanner::scan(&cfg, &[legacy.clone()], &root.join("icons"), false).unwrap();
    assert_eq!(refreshed.apps[0].metadata.name, "Fixture App");
    assert!(!refreshed.apps[0].metadata.name_from_filename);
    let cached_again = scanner::scan(&cfg, &refreshed.apps, &root.join("icons"), false).unwrap();
    assert_eq!(cached_again.apps[0].metadata.name, "Fixture App");
    assert_eq!(scan.apps[0].desktop_entries, vec![external.clone()]);
    assert_eq!(fs::read_dir(&entries).unwrap().count(), 1);
    assert_eq!(fs::read_to_string(&external).unwrap(), entry);
    assert!(desktop::remove_owned(&external).is_err());
    fs::remove_file(&external).unwrap();
    let owned = desktop::integrate(&app).unwrap();
    assert!(desktop::is_owned(&owned));
    assert_eq!(desktop::integrate(&app).unwrap(), owned);
    let text = fs::read_to_string(&owned).unwrap();
    assert!(desktop::references(&text, &p));
    assert!(!text.contains("malicious"));
    let replacement = apps.join("Fixture App Next.AppImage");
    fixture(&replacement, Some("2.0"), 62);
    let mut moved = app.clone();
    moved.path = replacement.clone();
    assert_eq!(desktop::repair(&moved).unwrap(), owned);
    let repaired = fs::read_to_string(&owned).unwrap();
    assert!(desktop::references(&repaired, &replacement));
    assert!(!desktop::references(&repaired, &p));
    assert!(desktop::is_owned(&owned));
    desktop::repair(&app).unwrap();
    assert!(desktop::references(
        &fs::read_to_string(&owned).unwrap(),
        &p
    ));
    let validator = std::process::Command::new("desktop-file-validate")
        .arg(&owned)
        .output();
    if let Ok(v) = validator {
        assert!(v.status.success(), "{}", String::from_utf8_lossy(&v.stdout));
    }
    let mut f = fs::OpenOptions::new().append(true).open(&owned).unwrap();
    f.write_all(b"\n# changed by someone else\n").unwrap();
    assert!(!desktop::is_owned(&owned));
    assert!(desktop::remove_owned(&owned).is_err());
    fs::remove_file(&owned).unwrap();
    let lock = updater::AppLock::acquire(&app.id).unwrap();
    assert!(updater::AppLock::acquire(&app.id).is_err());
    drop(lock);
    let original = fs::read(&p).unwrap();
    let stage = tempfile::NamedTempFile::new_in(&apps).unwrap();
    fixture(stage.path(), Some("2.0"), 62);
    updater::install_validated(&app, stage, 2).unwrap();
    let installed = record(&p);
    updater::rollback(&installed, &cfg).unwrap();
    assert_eq!(fs::read(&p).unwrap(), original);
    assert_eq!(updater::backups(&record(&p)).len(), 2);
    removal_workflows(&root.join("removal-workflows"));
    network_workflows(&apps, &cfg);
    multipart_workflow(&root.join("multipart-workflow"), &cfg);
    signature_workflow(&apps, &cfg);
    coordinator_workflow(&apps, cfg);
    self_management_workflow(&root.join("self-management"));
    dynamic_github_workflow();
    catalog_install_workflow(&root.join("catalog-install"));
    catalog_icon_workflow();
    catalog_cache_workflow(&root.join("catalog-cache"));
}

fn catalog_icon_workflow() {
    use appvault::catalog;
    use image::ImageEncoder;
    let mut pixels = vec![0u8; 192 * 192 * 4];
    for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        pixel.copy_from_slice(&[
            (index.wrapping_mul(31) ^ (index >> 7)) as u8,
            (index.wrapping_mul(17) ^ (index >> 3)) as u8,
            (index.wrapping_mul(13) ^ (index >> 5)) as u8,
            255,
        ]);
    }
    let mut png = vec![];
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&pixels, 192, 192, image::ExtendedColorType::Rgba8)
        .unwrap();
    let server = tls_server("200 OK", png, None);
    let port = url::Url::parse(&server).unwrap().port().unwrap();
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .resolve("appimage.github.io", ([127, 0, 0, 1], port).into())
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let legacy_url = "https://appimage.github.io/Icon_Test/icons/192x192/icon.png";
        let downloaded = catalog::load_icon(&client, legacy_url).await.unwrap();
        assert_eq!(downloaded.1, [192, 192]);
        assert_eq!(downloaded.0.len(), 192 * 192 * 4);
        // The one-response server is now gone; the next load must decode the disk cache.
        let cached = catalog::load_icon(&client, legacy_url).await.unwrap();
        assert_eq!(cached, downloaded);
    });
}

fn catalog_cache_workflow(root: &std::path::Path) {
    use appvault::{
        catalog, storage,
        tasks::{Backend, Command, Event},
    };
    fs::create_dir(root).unwrap();
    let data = serde_json::to_vec(&serde_json::json!({"version":1,"items":[{
        "name":"Offline_App","categories":["Utility"],"links":[{"type":"GitHub","url":"publisher/offline"}]
    }]})).unwrap();
    let catalog = catalog::parse(&data, updater::now()).unwrap();
    let cache = catalog::cache_path();
    storage::atomic_json(&cache, &catalog).unwrap();
    let original = fs::read(&cache).unwrap();
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .resolve("appimage.github.io", ([127, 0, 0, 1], 9).into())
        .connect_timeout(std::time::Duration::from_millis(200))
        .timeout(std::time::Duration::from_secs(1))
        .build()
        .unwrap();
    let cfg = Config {
        directory: root.join("Applications"),
        auto_discover: false,
        auto_check: false,
        monitor: false,
        ..Default::default()
    };
    let backend = Backend::with_client(cfg, || {}, client).unwrap();
    backend.send(Command::LoadCatalog(false));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "Fresh cached catalog was not returned"
        );
        if let Ok(Event::Catalog(result, refreshing)) = backend
            .rx
            .recv_timeout(std::time::Duration::from_millis(100))
        {
            assert!(!refreshing);
            assert_eq!(result.unwrap().entries[0].name, "Offline App");
            break;
        }
    }
    backend.send(Command::LoadCatalog(true));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut received_cache = false;
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "Offline catalog refresh did not finish"
        );
        if let Ok(Event::Catalog(result, refreshing)) = backend
            .rx
            .recv_timeout(std::time::Duration::from_millis(100))
        {
            match result {
                Ok(catalog) => {
                    assert!(refreshing);
                    assert_eq!(catalog.entries[0].name, "Offline App");
                    received_cache = true;
                }
                Err(_) => {
                    assert!(!refreshing && received_cache);
                    break;
                }
            }
        }
    }
    assert_eq!(fs::read(&cache).unwrap(), original);
    drop(backend);
}

fn catalog_install_workflow(root: &std::path::Path) {
    use appvault::{catalog, installer};
    if installer::architecture().ok() != Some("x86_64") {
        return;
    }
    fs::create_dir(root).unwrap();
    let image = root.join("source.AppImage");
    fixture_named(&image, Some("2.0"), 62, "Catalog Fixture");
    let url = tls_server("200 OK", fs::read(image).unwrap(), None);
    let data = serde_json::to_vec(&serde_json::json!({"version":1,"items":[{
        "name":"Catalog_Fixture","description":null,"categories":["Utility"],"icons":null,
        "links":[{"type":"Download","url":url}]
    }]}))
    .unwrap();
    let catalog = catalog::parse(&data, updater::now()).unwrap();
    let entry = &catalog.entries[0];
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let cfg = Config {
        directory: root.join("Applications"),
        auto_integrate: false,
        auto_discover: false,
        auto_check: false,
        ..Default::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let mut source = entry.source.clone().unwrap();
        assert!(
            installer::inspect_source(&client, source.clone(), &cfg, Some(&entry.name))
                .await
                .is_err()
        );
        source.verified = true; // An explicit click on the catalog's Install button.
        let plan = installer::inspect_source(&client, source, &cfg, Some(&entry.name))
            .await
            .unwrap();
        let outcome = installer::install(
            &client,
            plan,
            &cfg,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await
        .unwrap();
        assert!(outcome.app.path.is_file());
        assert!(outcome.app.executable);
        assert!(outcome.app.integrated());
        assert_eq!(outcome.app.metadata.version.as_deref(), Some("2.0"));
        assert_eq!(
            outcome.app.source.as_ref().unwrap().kind,
            SourceKind::Direct
        );
        assert!(
            catalog
                .installed_ids(std::slice::from_ref(&outcome.app))
                .contains(&entry.id)
        );
        assert!(desktop::references(
            &fs::read_to_string(&outcome.app.desktop_entries[0]).unwrap(),
            &outcome.app.path
        ));
        assert!(outcome.warnings.is_empty());
    });
}

fn self_management_workflow(root: &std::path::Path) {
    use appvault::self_manage;
    use sha2::{Digest, Sha256};
    let (machine, arch) = match std::env::consts::ARCH {
        "x86_64" => (62, "x86_64"),
        "aarch64" => (183, "aarch64"),
        "x86" => (3, "i686"),
        "arm" => (40, "arm"),
        "riscv64" => (243, "riscv64"),
        _ => return,
    };
    fs::create_dir(root).unwrap();
    let downloads = root.join("Downloads with spaces");
    fs::create_dir(&downloads).unwrap();
    let image = downloads.join("AppVault download.AppImage");
    fixture_named(&image, Some(env!("CARGO_PKG_VERSION")), machine, "AppVault");
    let original = fs::read(&image).unwrap();
    let cfg = Config {
        directory: root.join("My Applications"),
        auto_check: false,
        ..Default::default()
    };
    fs::create_dir(&cfg.directory).unwrap();
    let installed = cfg.directory.join("AppVault.AppImage");
    fs::write(&installed, b"another file").unwrap();
    assert!(self_manage::install_image(&image, &cfg).is_err());
    assert_eq!(fs::read(&image).unwrap(), original);
    assert_eq!(fs::read(&installed).unwrap(), b"another file");
    fs::remove_file(&installed).unwrap();

    // A foreign launcher must not be broken by moving its existing target.
    let foreign = appvault::config::data_home().join("applications/self-foreign.desktop");
    let foreign_text = format!(
        "[Desktop Entry]\nName=AppVault\nExec={}\n",
        desktop::quoted_exec(&image).unwrap()
    );
    fs::write(&foreign, &foreign_text).unwrap();
    assert!(self_manage::install_image(&image, &cfg).is_err());
    assert!(image.exists());
    assert!(!installed.exists());
    assert_eq!(fs::read_to_string(&foreign).unwrap(), foreign_text);
    fs::remove_file(foreign).unwrap();

    self_manage::install_image(&image, &cfg).unwrap();
    assert!(!image.exists()); // The original is removed after installation succeeds.
    assert_eq!(fs::read(&installed).unwrap(), original);
    let state = self_manage::status().unwrap();
    let app = state.installed.unwrap();
    assert_eq!(app.path, installed);
    assert_eq!(app.source.as_ref().unwrap().url, self_manage::REPOSITORY);
    assert!(app.source.as_ref().unwrap().verified);
    let entry = appvault::config::data_home().join("applications/io.appvault.AppVault.desktop");
    assert!(desktop::is_owned(&entry));
    let text = fs::read_to_string(&entry).unwrap();
    assert!(desktop::references(&text, &installed));
    assert!(text.contains("Icon=io.appvault.AppVault"));
    let fields = desktop::parse_entry(&text);
    assert_eq!(
        fields["Exec"],
        format!("{} %f", desktop::quoted_exec(&installed).unwrap())
    );
    for mime in ["application/vnd.appimage", "application/x-iso9660-appimage"] {
        assert!(fields["MimeType"].split(';').any(|item| item == mime));
    }
    assert!(
        appvault::config::data_home()
            .join("icons/hicolor/256x256/apps/io.appvault.AppVault.png")
            .exists()
    );
    let before_inode = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&installed).unwrap());
    self_manage::install_image(&installed, &cfg).unwrap();
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(&fs::metadata(&installed).unwrap()),
        before_inode
    );
    assert!(
        scanner::scan(&cfg, &[], &root.join("icons"), false)
            .unwrap()
            .apps
            .is_empty()
    );

    let payload_path = root.join("new-package");
    fixture_named(&payload_path, Some("9.0.0"), machine, "AppVault");
    let payload = fs::read(payload_path).unwrap();
    let asset_url = tls_server("200 OK", payload.clone(), None);
    let data = serde_json::json!([{
        "tag_name":"v9.0.0", "draft":false, "prerelease":false,
        "assets":[{"name":format!("AppVault-9.0.0-{arch}.AppImage"), "browser_download_url":asset_url,
            "size":payload.len(), "digest":format!("sha256:{}",hex::encode(Sha256::digest(&payload)))}]
    }]);
    let api_url = tls_server("200 OK", serde_json::to_vec(&data).unwrap(), None);
    let port = url::Url::parse(&api_url).unwrap().port().unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .danger_accept_invalid_certs(true)
        .resolve("api.github.com", ([127, 0, 0, 1], port).into())
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = appvault::config::state_dir().join("self-installation.json");
    let old_registration = fs::read(&registry).unwrap();
    let updated = rt
        .block_on(self_manage::update(
            &client,
            &cfg,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        ))
        .unwrap();
    assert_eq!(fs::read(&installed).unwrap(), payload);
    assert!(updated.restart_required);
    assert!(updated.can_rollback);
    // Simulate an exit after atomic replacement but before updating registration.
    let old: serde_json::Value = serde_json::from_slice(&old_registration).unwrap();
    fs::write(&registry, old_registration).unwrap();
    let pending = appvault::config::state_dir().join("self-update-pending.json");
    fs::write(&pending, serde_json::to_vec(&serde_json::json!({"path":installed,"previous_sha256":old["sha256"],"next_sha256":hex::encode(Sha256::digest(&payload)),"version":"9.0.0"})).unwrap()).unwrap();
    assert_eq!(
        self_manage::status()
            .unwrap()
            .installed
            .unwrap()
            .metadata
            .version
            .as_deref(),
        Some("9.0.0")
    );
    assert!(!pending.exists());
    assert_eq!(
        updated
            .installed
            .as_ref()
            .unwrap()
            .metadata
            .version
            .as_deref(),
        Some("v9.0.0")
    );
    assert!(desktop::references(
        &fs::read_to_string(&entry).unwrap(),
        &installed
    ));
    assert_eq!(
        fs::read(
            updater::backups(updated.installed.as_ref().unwrap())
                .first()
                .unwrap()
        )
        .unwrap(),
        original
    );
    let restored = self_manage::rollback(&cfg).unwrap();
    assert_eq!(fs::read(&installed).unwrap(), original);
    assert!(!restored.restart_required);
    assert!(desktop::references(
        &fs::read_to_string(&entry).unwrap(),
        &installed
    ));

    // Hash binding prevents adopting an externally replaced file as our own update.
    fixture_named(&installed, Some("8.0.0"), machine, "AppVault");
    assert!(self_manage::status().is_err());
    fs::write(&installed, original).unwrap();
    assert!(self_manage::status().is_ok());
}

fn removal_workflows(root: &std::path::Path) {
    fs::create_dir(root).unwrap();
    let entries = appvault::config::data_home().join("applications");
    let p = root.join("Remove With Spaces.AppImage");
    fixture(&p, Some("1.0"), 62);
    let mut app = record(&p);
    let owned = desktop::integrate(&app).unwrap();
    let alias = root.join("image-alias");
    std::os::unix::fs::symlink(&p, &alias).unwrap();
    let external = entries.join("remove-external.desktop");
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=Different Name\nExec=env TEST=1 {} %U\n",
        desktop::quoted_exec(&alias).unwrap()
    );
    fs::write(&external, &text).unwrap();
    let unrelated_image = root.join("Unrelated.AppImage");
    fixture(&unrelated_image, Some("1.0"), 62);
    let unrelated = entries.join("remove-unrelated.desktop");
    let unrelated_text = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\n",
        app.metadata.name,
        desktop::quoted_exec(&unrelated_image).unwrap()
    );
    fs::write(&unrelated, &unrelated_text).unwrap();
    app.desktop_entries = vec![owned.clone(), external.clone()];
    app.managed_desktop_entries = vec![owned.clone()];

    // A selected launcher changed after the dialog opened. Preflight must stop
    // before deleting either the AppImage or any valid selected launcher.
    fs::write(&external, &unrelated_text).unwrap();
    assert!(updater::remove(&app, std::slice::from_ref(&external)).is_err());
    assert!(p.exists());
    assert!(owned.exists());
    assert_eq!(fs::read_to_string(&external).unwrap(), unrelated_text);
    // A path that was not among this application's entries is never authorized.
    assert!(updater::remove(&app, std::slice::from_ref(&unrelated)).is_err());
    assert!(p.exists());
    fs::write(&external, &text).unwrap();
    let result = updater::remove(&app, std::slice::from_ref(&external)).unwrap();
    assert_eq!(result.removed_entries, 2);
    assert_eq!(result.retained_entries, 0);
    assert!(!p.exists());
    assert!(!owned.exists());
    assert!(!external.exists());
    assert!(!desktop::is_owned(&owned));
    assert_eq!(fs::read_to_string(&unrelated).unwrap(), unrelated_text);
    assert!(unrelated_image.exists());

    // Other managers' entries are retained unless selected, with a visible count.
    let p = root.join("Keep External.AppImage");
    fixture(&p, Some("1.0"), 62);
    let mut app = record(&p);
    let owned = desktop::integrate(&app).unwrap();
    let external = entries.join("keep-external.desktop");
    let text = format!(
        "[Desktop Entry]\nExec={} %F\n",
        desktop::quoted_exec(&p).unwrap()
    );
    fs::write(&external, &text).unwrap();
    app.desktop_entries = vec![owned.clone(), external.clone()];
    let result = updater::remove(&app, &[]).unwrap();
    assert_eq!(result.removed_entries, 1);
    assert_eq!(result.retained_entries, 1);
    assert!(!p.exists());
    assert!(!owned.exists());
    assert_eq!(fs::read_to_string(&external).unwrap(), text);

    // Externally modified AppVault entries also require explicit permission.
    for confirmed in [false, true] {
        let p = root.join(format!("Modified {confirmed}.AppImage"));
        fixture(&p, Some("1.0"), 62);
        let mut app = record(&p);
        let owned = desktop::integrate(&app).unwrap();
        let text = format!("{}\n# modified\n", fs::read_to_string(&owned).unwrap());
        fs::write(&owned, &text).unwrap();
        assert!(!desktop::is_owned(&owned));
        app.desktop_entries = vec![owned.clone()];
        let selection = if confirmed {
            vec![owned.clone()]
        } else {
            vec![]
        };
        let result = updater::remove(&app, &selection).unwrap();
        assert_eq!(result.removed_entries, usize::from(confirmed));
        assert_eq!(result.retained_entries, usize::from(!confirmed));
        assert!(!p.exists());
        assert_eq!(owned.exists(), !confirmed);
    }

    // An entry removed by another tool since scanning does not block removal.
    let p = root.join("Missing Entry.AppImage");
    fixture(&p, Some("1.0"), 62);
    let mut app = record(&p);
    app.desktop_entries = vec![entries.join("already-removed.desktop")];
    let result = updater::remove(&app, &app.desktop_entries).unwrap();
    assert_eq!(result.removed_entries, 0);
    assert!(!p.exists());

    // A cleanup failure must preserve the AppImage, not strand its launcher.
    let p = root.join("Failed Cleanup.AppImage");
    fixture(&p, Some("1.0"), 62);
    let mut app = record(&p);
    let external = entries.join("failed-cleanup.desktop");
    fs::write(
        &external,
        format!(
            "[Desktop Entry]\nExec={}\n",
            desktop::quoted_exec(&p).unwrap()
        ),
    )
    .unwrap();
    app.desktop_entries = vec![external.clone()];
    let ledger = appvault::config::state_dir().join("integrations.json");
    let original_ledger = fs::read(&ledger).unwrap();
    fs::write(&ledger, b"invalid ownership data").unwrap();
    let result = updater::remove(&app, std::slice::from_ref(&external));
    fs::write(&ledger, original_ledger).unwrap();
    assert!(result.unwrap_err().to_string().contains("was kept"));
    assert!(p.exists());
    assert!(external.exists());
}

fn dynamic_github_workflow() {
    use sha2::{Digest, Sha256};
    use std::{
        io::Read,
        net::TcpListener,
        sync::{Mutex, atomic::AtomicUsize},
    };
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key.into())
        .unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let generation = Arc::new(AtomicUsize::new(1));
    let server_generation = generation.clone();
    let routes = Arc::new(Mutex::new(Vec::new()));
    let server_routes = routes.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let fixture_dir = tempfile::tempdir().unwrap();
    let image = fixture_dir.path().join("App-v2.0-x86_64.AppImage");
    fixture_named(&image, Some("2.0"), 62, "GitHub Installed App");
    let payload = fs::read(&image).unwrap();
    let digest = hex::encode(Sha256::digest(&payload));
    let server_digest = digest.clone();
    let server = std::thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            let (tcp, _) = match listener.accept() {
                Ok(value) => value,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            tcp.set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let mut stream = rustls::StreamOwned::new(
                rustls::ServerConnection::new(config.clone()).unwrap(),
                tcp,
            );
            let mut data = [0u8; 16384];
            let n = stream.read(&mut data).unwrap();
            let request = String::from_utf8_lossy(&data[..n]);
            let path = request
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap();
            server_routes.lock().unwrap().push(path.to_owned());
            if path.starts_with("/new-owner/renamed/releases/download/") {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
                continue;
            }
            let version = format!("v{}.0", server_generation.load(Ordering::Relaxed));
            let (status, headers, body) = if path.starts_with("/repos/owner/App/releases") {
                (
                    "403 Forbidden",
                    format!(
                        "X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {}\r\n",
                        updater::now() + 3600
                    ),
                    "API rate limit exceeded".into(),
                )
            } else if path == "/owner/App/releases/latest" {
                (
                    "302 Found",
                    format!(
                        "Location: https://github.com/new-owner/renamed/releases/tag/{version}\r\n"
                    ),
                    String::new(),
                )
            } else if path.starts_with("/new-owner/renamed/releases/tag/") {
                (
                    "200 OK",
                    String::new(),
                    "<html><span class=\"Label\">Latest</span></html>".into(),
                )
            } else if path.starts_with("/new-owner/renamed/releases/expanded_assets/") {
                (
                    "200 OK",
                    String::new(),
                    format!(
                        "<ul><li><a href=\"/new-owner/renamed/releases/download/{version}/App-{version}-x86_64.AppImage\">AppImage</a><span>sha256:{}</span></li></ul>",
                        server_digest
                    ),
                )
            } else {
                ("404 Not Found", String::new(), "Unknown test route".into())
            };
            let response = format!(
                "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            let _ = stream.flush();
        }
    });
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .resolve("github.com", address)
        .resolve("api.github.com", address)
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let mut app = AppRecord {
        source: Some(UpdateSource {
            kind: SourceKind::GitHub,
            url: "https://github.com/owner/App".into(),
            version: None,
            ..source()
        }),
        metadata: Metadata {
            version: Some("0.9".into()),
            architecture: "x86_64".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        providers::check(&client, &mut app, false).await;
        assert_eq!(app.update_state, UpdateState::Available, "{:?}", app.error);
        assert_eq!(app.release.as_ref().unwrap().version, "v1.0");
        assert_eq!(app.retry_host.as_deref(), Some("api.github.com"));
        generation.store(2, Ordering::Relaxed);
        providers::check(&client, &mut app, false).await;
        assert_eq!(app.update_state, UpdateState::Available, "{:?}", app.error);
        let release = app.release.as_ref().unwrap();
        assert_eq!(release.version, "v2.0");
        assert!(
            release
                .url
                .starts_with("https://github.com/new-owner/renamed/releases/download/")
        );
        assert!(release.url.ends_with("App-v2.0-x86_64.AppImage"));
        assert_eq!(release.checksum.as_deref(), Some(digest.as_str()));
        if appvault::installer::architecture().ok() == Some("x86_64") {
            let cfg = Config {
                directory: fixture_dir.path().join("Installed apps with spaces"),
                auto_integrate: false,
                auto_discover: false,
                monitor: false,
                auto_check: false,
                ..Default::default()
            };
            let plan = appvault::installer::inspect_repository(
                &client,
                "https://github.com/owner/App/releases/latest",
                "",
                &cfg,
            )
            .await
            .unwrap();
            assert_eq!(plan.source.url, "https://github.com/owner/App");
            assert_eq!(plan.release.asset_name, "App-v2.0-x86_64.AppImage");
            assert!(plan.source.release_tag.is_none());
            assert!(plan.source.asset_pattern.is_empty());
            assert!(!plan.path().unwrap().exists());

            // Each failed download leaves no executable, launcher, or staging file behind.
            for (status, body, checksum) in [
                (
                    "500 Internal Server Error",
                    b"download failed".to_vec(),
                    None,
                ),
                ("200 OK", b"<html>not an AppImage</html>".to_vec(), None),
                ("200 OK", fs::read(&image).unwrap(), Some("00".repeat(32))),
            ] {
                let mut broken = plan.clone();
                broken.release.url = tls_server(status, body, None);
                broken.release.checksum = checksum;
                broken.release.checksum_kind = Some("sha256".into());
                assert!(
                    appvault::installer::install(
                        &client,
                        broken,
                        &cfg,
                        Arc::new(AtomicBool::new(false)),
                        |_| {}
                    )
                    .await
                    .is_err()
                );
                assert!(!plan.path().unwrap().exists());
                assert_eq!(fs::read_dir(&cfg.directory).unwrap().count(), 0);
            }
            assert!(
                appvault::installer::install(
                    &client,
                    plan.clone(),
                    &cfg,
                    Arc::new(AtomicBool::new(true)),
                    |_| {}
                )
                .await
                .is_err()
            );
            assert!(!plan.path().unwrap().exists());

            let mut cancelled = plan.clone();
            cancelled.release.url = tls_server("200 OK", fs::read(&image).unwrap(), None);
            cancelled.release.checksum = None;
            let cancel = Arc::new(AtomicBool::new(false));
            let from_progress = cancel.clone();
            let result = appvault::installer::install(&client, cancelled, &cfg, cancel, move |p| {
                if p.stage == updater::ProgressStage::Validating {
                    from_progress.store(true, Ordering::Relaxed);
                }
            })
            .await;
            assert_eq!(result.err().unwrap().to_string(), "Download cancelled");
            assert!(!plan.path().unwrap().exists());
            assert_eq!(fs::read_dir(&cfg.directory).unwrap().count(), 0);

            let mut changed = cfg.clone();
            changed.prerelease = true;
            assert!(
                appvault::installer::install(
                    &client,
                    plan.clone(),
                    &changed,
                    Arc::new(AtomicBool::new(false)),
                    |_| {}
                )
                .await
                .is_err()
            );
            let mut unsafe_name = plan.clone();
            unsafe_name.release.asset_name = "../outside.AppImage".into();
            assert!(
                appvault::installer::install(
                    &client,
                    unsafe_name,
                    &cfg,
                    Arc::new(AtomicBool::new(false)),
                    |_| {}
                )
                .await
                .is_err()
            );
            let wrong_image = fixture_dir.path().join("wrong-architecture.AppImage");
            fixture(&wrong_image, Some("2.0"), 183);
            let mut wrong_arch = plan.clone();
            wrong_arch.release.url = tls_server("200 OK", fs::read(wrong_image).unwrap(), None);
            wrong_arch.release.checksum = None;
            assert!(
                appvault::installer::install(
                    &client,
                    wrong_arch,
                    &cfg,
                    Arc::new(AtomicBool::new(false)),
                    |_| {}
                )
                .await
                .is_err()
            );
            assert!(!plan.path().unwrap().exists());

            // The coordinator must add/save the record even with automatic discovery disabled.
            let backend =
                appvault::tasks::Backend::with_client(cfg.clone(), || {}, client.clone()).unwrap();
            backend.send(appvault::tasks::Command::InstallGithub(Box::new(
                plan.clone(),
            )));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            use appvault::tasks::Event;
            use updater::ProgressStage::{Downloading, Integrating, Queued, Validating};
            let mut stages = Vec::new();
            let mut installed_id = None;
            let mut installed = loop {
                assert!(
                    std::time::Instant::now() < deadline,
                    "GitHub install did not finish"
                );
                match backend
                    .rx
                    .recv_timeout(std::time::Duration::from_millis(200))
                {
                    Ok(Event::Progress(id, progress)) if id == appvault::installer::ID => {
                        if stages.last() != Some(&progress.stage) {
                            stages.push(progress.stage);
                        }
                    }
                    Ok(Event::GithubInstalled(result)) => {
                        let (id, warnings) = result.unwrap();
                        assert!(warnings.is_empty(), "{warnings:?}");
                        installed_id = Some(id);
                    }
                    Ok(Event::Snapshot(apps)) => {
                        if let Some(app) = apps
                            .into_iter()
                            .find(|app| Some(&app.id) == installed_id.as_ref())
                        {
                            assert_eq!(app.path, plan.path().unwrap());
                            break app;
                        }
                    }
                    _ => {}
                }
            };
            assert_eq!(stages, [Queued, Downloading, Validating, Integrating]);
            drop(backend);
            assert!(installed.executable);
            assert_eq!(installed.metadata.name, "GitHub Installed App");
            assert_eq!(installed.metadata.version.as_deref(), Some("2.0"));
            assert!(installed.metadata.icon.as_ref().unwrap().is_file());
            assert!(installed.integrated());
            assert!(desktop::is_owned(&installed.desktop_entries[0]));
            assert!(desktop::references(
                &fs::read_to_string(&installed.desktop_entries[0]).unwrap(),
                &installed.path
            ));
            assert!(plan.already_installed(std::slice::from_ref(&installed)));
            let db = appvault::storage::Database::load(
                &appvault::config::state_dir().join("library.json"),
            )
            .unwrap();
            assert_eq!(
                db.apps
                    .iter()
                    .find(|a| a.id == installed.id)
                    .unwrap()
                    .source,
                installed.source
            );
            let original = fs::read(&installed.path).unwrap();
            assert!(
                appvault::installer::install(
                    &client,
                    plan.clone(),
                    &cfg,
                    Arc::new(AtomicBool::new(false)),
                    |_| {}
                )
                .await
                .is_err()
            );
            assert_eq!(fs::read(&installed.path).unwrap(), original);
            generation.store(3, Ordering::Relaxed);
            providers::check(&client, &mut installed, false).await;
            assert_eq!(
                installed.update_state,
                UpdateState::Available,
                "{:?}",
                installed.error
            );
            assert_eq!(installed.release.as_ref().unwrap().version, "v3.0");
            let next = appvault::installer::inspect_repository(
                &client,
                "https://github.com/owner/App",
                "",
                &cfg,
            )
            .await
            .unwrap();
            assert!(
                next.already_installed(std::slice::from_ref(&installed)),
                "A new version filename must not install the same application twice"
            );
            assert_eq!(
                installed.source.as_ref().unwrap().url,
                "https://github.com/owner/App"
            );
        }
    });
    assert_eq!(
        app.source.as_ref().unwrap().url,
        "https://github.com/owner/App"
    );
    let routes = routes.lock().unwrap();
    assert_eq!(
        routes.iter().filter(|p| p.starts_with("/repos/")).count(),
        1
    );
    drop(routes);
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
}

fn signature_workflow(apps: &std::path::Path, cfg: &Config) {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    if Command::new("gpg")
        .arg("--version")
        .stdout(Stdio::null())
        .status()
        .is_err()
    {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("GNUPGHOME").unwrap());
    fs::create_dir_all(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
    let key = Command::new("gpg")
        .args([
            "--batch",
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--quick-generate-key",
            "AppVault Test <test@example.invalid>",
            "ed25519",
            "sign",
            "0",
        ])
        .output()
        .unwrap();
    assert!(
        key.status.success(),
        "{}",
        String::from_utf8_lossy(&key.stderr)
    );
    let list = Command::new("gpg")
        .args(["--batch", "--with-colons", "--list-keys"])
        .output()
        .unwrap();
    let fingerprint = String::from_utf8_lossy(&list.stdout)
        .lines()
        .find(|l| l.starts_with("fpr:"))
        .unwrap()
        .split(':')
        .nth(9)
        .unwrap()
        .to_owned();
    let path = apps.join("Signed.AppImage");
    fixture(&path, Some("1.0"), 62);
    let mut app = record(&path);
    app.source = Some(UpdateSource {
        signing_fingerprint: Some(fingerprint),
        ..source()
    });
    let payload = apps.join("SignedPayload");
    fixture(&payload, Some("2.0"), 62);
    let sig = apps.join("SignedPayload.asc");
    let signed = Command::new("gpg")
        .args(["--batch", "--armor", "--detach-sign", "--output"])
        .arg(&sig)
        .arg(&payload)
        .output()
        .unwrap();
    assert!(signed.status.success());
    let body = fs::read(&payload).unwrap();
    let signature = fs::read(sig).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let client = reqwest::Client::builder()
            .https_only(true)
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let release = Release {
            version: "2.0".into(),
            url: tls_server("200 OK", body.clone(), None),
            signature_url: Some(tls_server("200 OK", signature, None)),
            ..Default::default()
        };
        updater::update(
            &client,
            &app,
            &release,
            cfg,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(fs::read(path).unwrap(), body);
    });
    let _ = Command::new("gpgconf")
        .args(["--kill", "gpg-agent"])
        .status();
}
fn network_workflows(apps: &std::path::Path, cfg: &Config) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let client = reqwest::Client::builder()
            .https_only(true)
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(3))
            .build()
            .unwrap();
        let path = apps.join("Network.AppImage");
        fixture(&path, Some("1.0"), 62);
        let mut app = record(&path);
        app.source = Some(source());
        let original = fs::read(&path).unwrap();
        let server = tls_server("404 Not Found", b"not found".to_vec(), None);
        let r = Release {
            version: "2".into(),
            url: server,
            ..Default::default()
        };
        assert!(
            updater::update(
                &client,
                &app,
                &r,
                cfg,
                Arc::new(AtomicBool::new(false)),
                |_| {}
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        let server = tls_server("200 OK", b"truncated".to_vec(), Some(5000));
        let r = Release { url: server, ..r };
        assert!(
            updater::update(
                &client,
                &app,
                &r,
                cfg,
                Arc::new(AtomicBool::new(false)),
                |_| {}
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        let next = apps.join("Payload");
        fixture(&next, Some("2.0"), 62);
        let payload = fs::read(&next).unwrap();
        let server = tls_server("200 OK", payload.clone(), None);
        let r = Release {
            url: server,
            checksum: Some("00".repeat(32)),
            checksum_kind: Some("sha256".into()),
            ..r
        };
        assert!(
            updater::update(
                &client,
                &app,
                &r,
                cfg,
                Arc::new(AtomicBool::new(false)),
                |_| {}
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        let r = Release {
            url: "https://example.invalid/Test.AppImage".into(),
            ..r
        };
        assert!(
            updater::update(
                &client,
                &app,
                &r,
                cfg,
                Arc::new(AtomicBool::new(true)),
                |_| {}
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        use sha2::Digest;
        let server = tls_server("200 OK", payload.clone(), None);
        let r = Release {
            url: server,
            checksum: Some(hex::encode(sha2::Sha256::digest(&payload))),
            ..r
        };
        let progress = Arc::new(AtomicBool::new(false));
        let progress2 = progress.clone();
        updater::update(
            &client,
            &app,
            &r,
            cfg,
            Arc::new(AtomicBool::new(false)),
            move |_| {
                progress2.store(true, Ordering::Relaxed);
            },
        )
        .await
        .unwrap();
        assert!(progress.load(Ordering::Relaxed));
        assert_eq!(fs::read(&path).unwrap(), payload);
        assert_eq!(
            fs::read(updater::backups(&app).first().unwrap()).unwrap(),
            original
        );
        assert!(!fs::read_dir(apps).unwrap().flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".appvault-download-")
        }));
        let mut unconfigured = record(&path);
        providers::check(&client, &mut unconfigured, false).await;
        assert_eq!(unconfigured.update_state, UpdateState::NotConfigured);
        unconfigured.source = Some(UpdateSource {
            verified: false,
            ..source()
        });
        providers::check(&client, &mut unconfigured, false).await;
        assert_eq!(unconfigured.update_state, UpdateState::NeedsConfirmation);
    });
}
fn multipart_workflow(root: &std::path::Path, cfg: &Config) {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir(root).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let client = reqwest::Client::builder()
            .https_only(true)
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        for case in [
            "success",
            "http-error",
            "whole-checksum",
            "part-checksum",
            "cancel",
            "wrong-architecture",
        ] {
            let path = root.join(format!("{case}.AppImage"));
            fixture(&path, Some("1.0"), 62);
            let mut app = record(&path);
            app.source = Some(source());
            let original = fs::read(&path).unwrap();
            let payload_path = root.join("replacement-payload");
            fixture(
                &payload_path,
                Some("2.0"),
                if case == "wrong-architecture" {
                    183
                } else {
                    62
                },
            );
            let payload = fs::read(&payload_path).unwrap();
            let (first, second) = payload.split_at(payload.len() / 2);
            let base = "App-2.0-x86_64.AppImage";
            let parts = [first, second]
                .into_iter()
                .enumerate()
                .map(|(index, bytes)| ReleasePart {
                    url: tls_server(
                        if case == "http-error" && index == 1 {
                            "500 Internal Server Error"
                        } else {
                            "200 OK"
                        },
                        bytes.to_vec(),
                        None,
                    ),
                    asset_name: format!("{base}.part{index:02}"),
                    size: Some(bytes.len() as u64),
                    checksum: Some(if case == "part-checksum" && index == 1 {
                        "0".repeat(64)
                    } else {
                        hex::encode(Sha256::digest(bytes))
                    }),
                })
                .collect::<Vec<_>>();
            let release = Release {
                version: "2.0".into(),
                url: parts[0].url.clone(),
                asset_name: base.into(),
                size: Some(payload.len() as u64),
                checksum: Some(if case == "whole-checksum" {
                    "0".repeat(64)
                } else {
                    hex::encode(Sha256::digest(&payload))
                }),
                checksum_kind: Some("sha256".into()),
                parts,
                ..Default::default()
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_on_progress = cancel.clone();
            let result = updater::update(&client, &app, &release, cfg, cancel, move |progress| {
                if case == "cancel" && progress.phase == "Downloading part 2/2" {
                    cancel_on_progress.store(true, Ordering::Relaxed);
                }
            })
            .await;
            if case == "success" {
                let backup = result.unwrap();
                assert_eq!(fs::read(&path).unwrap(), payload);
                assert_eq!(fs::read(backup).unwrap(), original);
                assert_eq!(
                    fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o751
                );
            } else {
                assert!(result.is_err(), "{case}");
                assert_eq!(fs::read(&path).unwrap(), original, "{case}");
                assert!(updater::backups(&app).is_empty(), "{case}");
            }
            assert!(!fs::read_dir(root).unwrap().flatten().any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".appvault-download-")
            }));
        }

        // Never fetch split files without integrity evidence for the whole image.
        let path = root.join("no-checksum.AppImage");
        fixture(&path, Some("1.0"), 62);
        let mut app = record(&path);
        app.source = Some(source());
        let original = fs::read(&path).unwrap();
        let release = Release {
            url: "https://example.invalid/part00".into(),
            asset_name: "App.AppImage".into(),
            parts: (0..2)
                .map(|index| ReleasePart {
                    url: format!("https://example.invalid/part{index:02}"),
                    asset_name: format!("App.AppImage.part{index:02}"),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let error = updater::update(
            &client,
            &app,
            &release,
            cfg,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("require a checksum or signature")
        );
        assert_eq!(fs::read(path).unwrap(), original);
    });
}

fn coordinator_workflow(apps: &std::path::Path, mut cfg: Config) {
    use appvault::tasks::{Backend, Command, Event};
    cfg.auto_integrate = false;
    cfg.monitor = false;
    let manual = apps.join("Manual URL.AppImage");
    fixture(&manual, None, 62);
    let original = fs::read(&manual).unwrap();
    let mut payload = original.clone();
    payload.extend_from_slice(b"updated fixture trailing data");
    let client = reqwest::Client::builder()
        .https_only(true)
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let backend = Backend::with_client(cfg.clone(), || {}, client).unwrap();
    assert!(Backend::start(cfg, || {}).is_err());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut found = false;
    while std::time::Instant::now() < deadline {
        if let Ok(Event::Snapshot(records)) =
            backend.rx.recv_timeout(std::time::Duration::from_secs(1))
            && records
                .iter()
                .any(|a| a.path == apps.join("Network.AppImage"))
        {
            found = true;
            break;
        }
    }
    assert!(found);
    let id = appvault::storage::id_for_path(&manual);
    let url = tls_server("200 OK", payload.clone(), None)
        .replace("/Fixture-x86_64.AppImage", "/download?platform=linux");
    let source = UpdateSource {
        url,
        version: None,
        ..source()
    };
    backend.send(Command::SetSource(id.clone(), Some(source.clone())));
    backend.send(Command::Download(id.clone(), source.clone()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut installed = None;
    while std::time::Instant::now() < deadline {
        match backend
            .rx
            .recv_timeout(std::time::Duration::from_millis(500))
        {
            Ok(Event::Notice(message, true)) => panic!("Manual download failed: {message}"),
            Ok(Event::Snapshot(records)) => {
                if let Some(record) = records.into_iter().find(|a| a.id == id)
                    && record.size == payload.len() as u64
                    && record.source.as_ref() == Some(&source)
                {
                    installed = Some(record);
                    break;
                }
            }
            _ => {}
        }
    }
    let installed = installed.expect("Manual download should finish and refresh the library");
    assert_eq!(fs::read(&manual).unwrap(), payload);
    assert_eq!(installed.metadata.version, None);
    assert_eq!(installed.update_state, UpdateState::UnknownVersion);
    assert!(installed.error.is_none());
    assert_eq!(
        fs::read(updater::backups(&installed).first().unwrap()).unwrap(),
        original
    );
    backend.send(Command::Shutdown);
    drop(backend);
    let db = appvault::storage::Database::load(&appvault::config::state_dir().join("library.json"))
        .unwrap();
    assert!(db.apps.len() >= 2);
    assert_eq!(
        db.apps.iter().find(|a| a.id == id).unwrap().source.as_ref(),
        Some(&source)
    );
}
