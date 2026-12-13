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
    network_workflows(&apps, &cfg);
    signature_workflow(&apps, &cfg);
    coordinator_workflow(&apps, cfg);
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
fn coordinator_workflow(apps: &std::path::Path, mut cfg: Config) {
    use appvault::tasks::{Backend, Command, Event};
    cfg.auto_integrate = false;
    cfg.monitor = false;
    let backend = Backend::start(cfg.clone(), || {}).unwrap();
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
    backend.send(Command::Shutdown);
    drop(backend);
    let db = appvault::storage::Database::load(&appvault::config::state_dir().join("library.json"))
        .unwrap();
    assert!(db.apps.len() >= 2);
}
