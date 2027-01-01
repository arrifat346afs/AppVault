use crate::{
    config::Config,
    model::{AppRecord, Release, ReleasePart},
};
use anyhow::{Context, Result, ensure};
use sha2::Digest;
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const MAX_IMAGE_SIZE: u64 = 16 * 1024 * 1024 * 1024;

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProgressStage {
    #[default]
    Queued,
    Downloading,
    Validating,
    Integrating,
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub stage: ProgressStage,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub bytes_per_second: f64,
    pub phase: String,
}
pub fn modified_ns(m: &fs::Metadata) -> u128 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default()
        .as_nanos()
}

pub struct AppLock {
    _file: fs::File,
}
impl AppLock {
    pub fn acquire(id: &str) -> Result<Self> {
        let dir = crate::config::state_dir().join("locks");
        fs::create_dir_all(&dir)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(format!("{id}.lock")))?;
        fs2::FileExt::try_lock_exclusive(&file)
            .context("This application already has an update or file operation in progress")?;
        Ok(Self { _file: file })
    }
}
pub(crate) fn assert_current(app: &AppRecord) -> Result<fs::Metadata> {
    let m = fs::symlink_metadata(&app.path)?;
    ensure!(
        m.is_file() && !m.file_type().is_symlink(),
        "Updating symbolic links is disabled; manage the original file explicitly"
    );
    ensure!(
        m.nlink() == 1,
        "File has multiple hard links; replacement would split them"
    );
    ensure!(
        m.dev() == app.device
            && m.ino() == app.inode
            && m.len() == app.size
            && modified_ns(&m) == app.modified_ns,
        "Application changed since it was scanned; rescan before updating"
    );
    Ok(m)
}
/// Best-effort Linux process detection. No process is ever signalled.
pub fn is_running(path: &Path) -> bool {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let Ok(procs) = fs::read_dir("/proc") else {
        return false;
    };
    for proc in procs.flatten() {
        if !proc
            .file_name()
            .to_string_lossy()
            .chars()
            .all(|c| c.is_ascii_digit())
        {
            continue;
        }
        if fs::read_link(proc.path().join("exe")).is_ok_and(|p| p == target) {
            return true;
        }
        if let Ok(file) = fs::File::open(proc.path().join("environ")) {
            let mut data = vec![];
            let _ = file.take(1024 * 1024).read_to_end(&mut data);
            use std::os::unix::ffi::OsStrExt;
            if data
                .split(|b| *b == 0)
                .filter_map(|v| v.strip_prefix(b"APPIMAGE="))
                .any(|v| Path::new(std::ffi::OsStr::from_bytes(v)) == target)
            {
                return true;
            }
        }
    }
    false
}
pub fn backups(app: &AppRecord) -> Vec<PathBuf> {
    let dir = backup_dir(app);
    let mut out: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|s| s == "AppImage"))
        .collect();
    out.sort_by_key(|p| std::cmp::Reverse(p.file_name().map(|s| s.to_os_string())));
    out
}
fn backup_dir(app: &AppRecord) -> PathBuf {
    app.path
        .parent()
        .unwrap_or(Path::new("."))
        .join(".appvault-backups")
        .join(&app.id)
}
pub fn install_validated(
    app: &AppRecord,
    staging: tempfile::NamedTempFile,
    retention: usize,
) -> Result<PathBuf> {
    install_with_policy(app, staging, retention, CommitPolicy::Ordinary)
}

#[derive(Clone, Copy)]
enum CommitPolicy {
    Ordinary,
    AppVault,
}
fn check_running(app: &AppRecord, policy: CommitPolicy) -> Result<()> {
    match policy {
        CommitPolicy::Ordinary => ensure!(
            !is_running(&app.path),
            "Application appears to be running. Close it before updating."
        ),
        // Only our registered, hash-matched AppImage can use atomic self-replacement.
        // Its existing mount and process continue reading the old inode until exit.
        CommitPolicy::AppVault => crate::self_manage::verify_managed(app)?,
    }
    Ok(())
}
pub(crate) fn validate_replacement(app: &AppRecord, path: &Path) -> Result<()> {
    validate_image(path, &app.metadata.architecture)
}

pub(crate) fn validate_image(path: &Path, architecture: &str) -> Result<()> {
    let info = crate::appimage::validate(path)?;
    ensure!(
        info.architecture == architecture,
        "AppImage architecture is {}, expected {architecture}",
        info.architecture
    );
    if info.format == 2 {
        backhand::FilesystemReader::from_reader_with_offset(
            std::io::BufReader::new(fs::File::open(path)?),
            info.offset,
        )
        .context("AppImage filesystem is malformed")?;
    }
    Ok(())
}
fn install_with_policy(
    app: &AppRecord,
    mut staging: tempfile::NamedTempFile,
    retention: usize,
    policy: CommitPolicy,
) -> Result<PathBuf> {
    let original = assert_current(app)?;
    check_running(app, policy)?;
    validate_replacement(app, staging.path())?;
    if matches!(policy, CommitPolicy::AppVault) {
        let icons = tempfile::tempdir()?;
        let metadata =
            crate::metadata::inspect(staging.path(), icons.path(), crate::self_manage::ID)?;
        ensure!(
            metadata.name == "AppVault",
            "The self-update payload is not an AppVault package; original retained"
        );
        crate::self_manage::prepare_commit(app, staging.path(), metadata.version)?;
    }
    staging
        .as_file()
        .set_permissions(fs::Permissions::from_mode(
            original.permissions().mode() & 0o777,
        ))?;
    staging.as_file_mut().flush()?;
    staging.as_file().sync_all()?;
    let dir = backup_dir(app);
    fs::create_dir_all(&dir)?;
    // A random suffix prevents overwriting a backup from the same clock tick.
    let mut backup = tempfile::Builder::new()
        .prefix(&format!(
            "{}-",
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
        ))
        .suffix(".AppImage")
        .tempfile_in(&dir)?;
    let mut src = fs::File::open(&app.path)?;
    std::io::copy(&mut src, backup.as_file_mut())?;
    backup
        .as_file()
        .set_permissions(fs::Permissions::from_mode(
            original.permissions().mode() & 0o777,
        ))?;
    backup.as_file().sync_all()?;
    assert_current(app)?;
    check_running(app, policy)?;
    let (_, backup_path) = backup.keep()?;
    fs::File::open(&dir)?.sync_all()?;
    // NamedTempFile is in the same directory/filesystem as the original. rename(2)
    // replaces the directory entry atomically; the original is never pre-deleted.
    staging.persist(&app.path).map_err(|e| {
        anyhow::anyhow!(
            "Replacement failed; backup retained at {}: {}",
            backup_path.display(),
            e.error
        )
    })?;
    fs::File::open(app.path.parent().unwrap())?.sync_all()?;
    for p in backups(app).into_iter().skip(retention.max(1)) {
        if let Err(e) = fs::remove_file(&p) {
            tracing::warn!(path=%p.display(),error=%e,"Could not prune old backup");
        }
    }
    Ok(backup_path)
}
pub async fn update(
    client: &reqwest::Client,
    app: &AppRecord,
    release: &Release,
    config: &Config,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(Progress) + Send + Sync + 'static,
) -> Result<PathBuf> {
    update_with_policy(
        client,
        app,
        release,
        config,
        cancel,
        progress,
        CommitPolicy::Ordinary,
    )
    .await
}
pub(crate) async fn update_self(
    client: &reqwest::Client,
    app: &AppRecord,
    release: &Release,
    config: &Config,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(Progress) + Send + Sync + 'static,
) -> Result<PathBuf> {
    update_with_policy(
        client,
        app,
        release,
        config,
        cancel,
        progress,
        CommitPolicy::AppVault,
    )
    .await
}
async fn update_with_policy(
    client: &reqwest::Client,
    app: &AppRecord,
    release: &Release,
    config: &Config,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(Progress) + Send + Sync + 'static,
    policy: CommitPolicy,
) -> Result<PathBuf> {
    let _lock = AppLock::acquire(&app.id)?;
    assert_current(app)?;
    check_running(app, policy)?;
    let staging = download_validated(client, app, release, cancel.clone(), progress).await?;
    let app = app.clone();
    let retention = config.backup_retention;
    tokio::task::spawn_blocking(move || {
        let _commit_lock = _lock;
        ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
        install_with_policy(&app, staging, retention, policy)
    })
    .await?
}

/// Download and inspect an image without executing it or changing a destination.
/// Callers keep the returned temporary file until their atomic commit succeeds.
pub(crate) async fn download_validated(
    client: &reqwest::Client,
    app: &AppRecord,
    release: &Release,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(Progress) + Send + Sync,
) -> Result<tempfile::NamedTempFile> {
    // AppImages can be several gigabytes; the shared client timeout is intended
    // for API calls and can otherwise abort a slow but healthy download.
    const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);
    const DOWNLOAD_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
    ensure!(
        app.source.as_ref().is_some_and(|s| s.verified),
        "Update source has not been confirmed"
    );
    crate::providers::https(&release.url)?;
    let mut staging = tempfile::Builder::new()
        .prefix(".appvault-download-")
        .tempfile_in(app.path.parent().context("No application directory")?)?;
    let multipart = !release.parts.is_empty();
    ensure!(
        !multipart || release.checksum.is_some() || release.signature_url.is_some(),
        "Split AppImages require a checksum or signature for the complete image"
    );
    let parts = if multipart {
        ensure!(
            (2..=128).contains(&release.parts.len()),
            "Invalid split AppImage part count"
        );
        for (index, part) in release.parts.iter().enumerate() {
            // Also validate cached manifests before making any requests.
            ensure!(
                crate::providers::split_asset_name(&part.asset_name)
                    == Some((release.asset_name.as_str(), index)),
                "Split AppImage parts are missing, duplicated or out of order"
            );
        }
        release.parts.clone()
    } else {
        vec![ReleasePart {
            url: release.url.clone(),
            size: release.size,
            ..Default::default()
        }]
    };
    for part in &parts {
        crate::providers::https(&part.url)?;
    }
    let mut total = release
        .size
        .or_else(|| parts.iter().try_fold(0u64, |n, p| n.checked_add(p.size?)));
    ensure!(
        total.is_none_or(|n| n <= MAX_IMAGE_SIZE),
        "Download exceeds 16 GiB safety limit"
    );
    use futures_util::StreamExt;
    let mut sha256 = sha2::Sha256::new();
    let mut sha1 = sha1::Sha1::new();
    let mut downloaded = 0;
    let start = Instant::now();
    let mut last = Instant::now();
    for (index, part) in parts.iter().enumerate() {
        ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
        let response = tokio::select! {
            r=client.get(&part.url).timeout(DOWNLOAD_TIMEOUT).send() => r?,
            _=wait_cancel(cancel.clone()) => anyhow::bail!("Download cancelled"),
        }
        .error_for_status()?;
        let expected_length = response.content_length().or(part.size);
        ensure!(
            expected_length.is_none_or(|n| n <= MAX_IMAGE_SIZE),
            "Download exceeds 16 GiB safety limit"
        );
        if let (Some(header), Some(expected)) = (response.content_length(), part.size) {
            ensure!(
                header == expected,
                "Download size differs from published release asset"
            );
        }
        if !multipart {
            total = expected_length;
        }
        let phase = if multipart {
            format!("Downloading part {}/{}", index + 1, parts.len())
        } else {
            "Downloading".into()
        };
        progress(Progress {
            stage: ProgressStage::Downloading,
            downloaded,
            total,
            phase: phase.clone(),
            bytes_per_second: downloaded as f64 / start.elapsed().as_secs_f64().max(0.01),
        });
        let mut stream = response.bytes_stream();
        let mut part_downloaded = 0u64;
        let mut part_hash = part.checksum.as_ref().map(|_| sha2::Sha256::new());
        loop {
            let next = tokio::select! {
                r=tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT,stream.next()) => r.context("Download stalled")?,
                _=wait_cancel(cancel.clone()) => anyhow::bail!("Download cancelled"),
            };
            let Some(chunk) = next else {
                break;
            };
            let chunk = chunk?;
            downloaded += chunk.len() as u64;
            part_downloaded += chunk.len() as u64;
            ensure!(
                downloaded <= MAX_IMAGE_SIZE,
                "Download exceeds 16 GiB safety limit"
            );
            staging.write_all(&chunk)?;
            sha256.update(&chunk);
            sha1.update(&chunk);
            if let Some(hash) = &mut part_hash {
                hash.update(&chunk);
            }
            if last.elapsed().as_millis() > 80 {
                progress(Progress {
                    stage: ProgressStage::Downloading,
                    downloaded,
                    total,
                    bytes_per_second: downloaded as f64 / start.elapsed().as_secs_f64().max(0.01),
                    phase: phase.clone(),
                });
                last = Instant::now();
            }
        }
        ensure!(
            expected_length.is_none_or(|n| n == part_downloaded),
            "Download length mismatch for part {}",
            index + 1
        );
        if let (Some(expected), Some(hash)) = (&part.checksum, part_hash) {
            ensure!(
                hex::encode(hash.finalize()).eq_ignore_ascii_case(expected.trim()),
                "Checksum mismatch for download part {}; original application was retained",
                index + 1
            );
        }
    }
    ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
    ensure!(
        total.is_none_or(|n| n == downloaded),
        "Download length mismatch"
    );
    progress(Progress {
        stage: ProgressStage::Validating,
        downloaded,
        total: Some(downloaded),
        bytes_per_second: 0.,
        phase: "Validating download".into(),
    });
    if let Some(expected) = &release.checksum {
        let actual = match release.checksum_kind.as_deref() {
            Some("sha256" | "sha-256") => hex::encode(sha256.finalize()),
            Some("sha1" | "sha-1") => hex::encode(sha1.finalize()),
            _ => anyhow::bail!("Unsupported checksum algorithm; refusing unchecked replacement"),
        };
        ensure!(
            actual.eq_ignore_ascii_case(expected.trim()),
            "Checksum mismatch; original application was retained"
        );
    }
    let pinned = app
        .source
        .as_ref()
        .and_then(|s| s.signing_fingerprint.clone());
    let signature = if release.checksum.is_none() || pinned.is_some() {
        if let Some(url) = &release.signature_url {
            let data = tokio::select! {
                r=crate::providers::bytes(client,url,1024*1024) => r?,
                _=wait_cancel(cancel.clone()) => anyhow::bail!("Download cancelled"),
            };
            let mut sig = tempfile::NamedTempFile::new()?;
            sig.write_all(&data)?;
            Some(sig)
        } else {
            ensure!(
                pinned.is_none(),
                "No detached signature is available for the configured signing key"
            );
            None
        }
    } else {
        None
    };
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
        if let Some(signature) = signature {
            verify_signature(staging.path(), signature.path(), pinned.as_deref())?;
        }
        ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
        validate_replacement(&app, staging.path())?;
        ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
        Ok(staging)
    })
    .await?
}

pub fn signature_status_trusted(status: &str, pinned: Option<&str>) -> bool {
    let valid: Vec<_> = status
        .lines()
        .filter_map(|line| line.strip_prefix("[GNUPG:] VALIDSIG "))
        .collect();
    if let Some(pin) = pinned {
        let pin = pin.split_whitespace().collect::<String>().to_uppercase();
        if ![40, 64].contains(&pin.len()) || !pin.chars().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
        valid.iter().any(|line| {
            line.split_whitespace()
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(&pin))
                || line
                    .split_whitespace()
                    .last()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&pin))
        })
    } else {
        !valid.is_empty()
            && status.lines().any(|line| {
                line.starts_with("[GNUPG:] TRUST_FULLY")
                    || line.starts_with("[GNUPG:] TRUST_ULTIMATE")
            })
    }
}
fn verify_signature(image: &Path, signature: &Path, pinned: Option<&str>) -> Result<()> {
    use std::process::{Command, Stdio};
    let mut log = tempfile::tempfile()?;
    let mut child = Command::new("gpg")
        .args([
            "--no-options",
            "--batch",
            "--no-auto-key-retrieve",
            "--no-auto-key-import",
            "--status-fd=1",
            "--verify",
        ])
        .arg(signature)
        .arg(image)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::null())
        .spawn()
        .context("Signature verification requires GnuPG (gpg) and a trusted publisher key")?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > std::time::Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Signature verifier timed out");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    use std::io::{Seek, SeekFrom};
    log.seek(SeekFrom::Start(0))?;
    let mut text = String::new();
    log.take(1024 * 1024).read_to_string(&mut text)?;
    ensure!(
        status.success() && signature_status_trusted(&text, pinned),
        "Signature could not be verified against a trusted key. Import and verify the publisher key yourself, then configure its full fingerprint."
    );
    Ok(())
}
pub(crate) async fn wait_cancel(cancel: Arc<AtomicBool>) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}
pub fn rollback(app: &AppRecord, config: &Config) -> Result<PathBuf> {
    rollback_with_policy(app, config, CommitPolicy::Ordinary)
}
pub(crate) fn rollback_self(app: &AppRecord, config: &Config) -> Result<PathBuf> {
    rollback_with_policy(app, config, CommitPolicy::AppVault)
}
fn rollback_with_policy(app: &AppRecord, config: &Config, policy: CommitPolicy) -> Result<PathBuf> {
    let _lock = AppLock::acquire(&app.id)?;
    let previous = backups(app)
        .first()
        .context("No backup is available")?
        .clone();
    let mut stage =
        tempfile::NamedTempFile::new_in(app.path.parent().context("No application directory")?)?;
    std::io::copy(&mut fs::File::open(previous)?, stage.as_file_mut())?;
    install_with_policy(app, stage, config.backup_retention, policy)
}
#[derive(Debug, Default)]
pub struct RemovalReport {
    pub removed_entries: usize,
    pub retained_entries: usize,
}

pub fn remove(app: &AppRecord, confirmed_entries: &[PathBuf]) -> Result<RemovalReport> {
    let _lock = AppLock::acquire(&app.id)?;
    assert_current(app)?;
    ensure!(
        !is_running(&app.path),
        "Close the application before removing it"
    );
    let mut entries = app.desktop_entries.clone();
    entries.extend(app.managed_desktop_entries.iter().cloned());
    entries.sort();
    entries.dedup();
    ensure!(
        confirmed_entries.iter().all(|p| entries.contains(p)),
        "Desktop entry selection changed; reopen the removal confirmation"
    );
    let mut report = RemovalReport::default();
    let mut selected = Vec::new();
    // Preflight all selected entries before deleting anything. Resolve Exec/TryExec
    // now, since canonicalization cannot identify the image after it is deleted.
    for entry in &entries {
        match fs::symlink_metadata(entry) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("Cannot inspect {}", entry.display())),
        }
        let owned = crate::desktop::is_owned(entry);
        if owned || confirmed_entries.contains(entry) {
            let mut text = String::new();
            fs::File::open(entry)?
                .take(256 * 1024)
                .read_to_string(&mut text)?;
            ensure!(
                crate::desktop::references(&text, &app.path),
                "Desktop entry {} no longer points to this AppImage. Nothing was removed; reopen the removal confirmation.",
                entry.display()
            );
            selected.push((entry, owned));
        } else {
            report.retained_entries += 1;
        }
    }
    // If cleanup fails (for example, a system entry needs privileges), retain
    // the AppImage and report the error rather than leave a broken launcher.
    for (entry, owned) in selected {
        let result = if owned {
            crate::desktop::remove_owned(entry)
        } else {
            crate::desktop::remove_confirmed(entry, &app.path)
        };
        result.with_context(|| {
            format!(
                "Desktop entry cleanup failed; {} was kept",
                app.path.display()
            )
        })?;
        report.removed_entries += 1;
    }
    assert_current(app)?;
    fs::remove_file(&app.path)
        .context("Desktop entries were cleaned up, but the AppImage could not be removed")?;
    Ok(report)
}
