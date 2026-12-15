//! AppVault's own installation and updates, independent of the user's library.
use crate::{config::Config, model::*, providers, updater};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

pub const ID: &str = "appvault-self";
pub const REPOSITORY: &str = "https://github.com/arrifat346afs/AppVault";
pub const RELEASES: &str = "https://github.com/arrifat346afs/AppVault/releases";

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub runtime_image: Option<PathBuf>,
    pub installed: Option<AppRecord>,
    pub restart_required: bool,
    pub can_rollback: bool,
}
#[derive(Serialize, Deserialize)]
struct Installation {
    app: AppRecord,
    sha256: String,
}
#[derive(Serialize, Deserialize)]
struct PendingCommit {
    path: PathBuf,
    previous_sha256: String,
    next_sha256: String,
    version: Option<String>,
}
fn pending_path() -> PathBuf {
    crate::config::state_dir().join("self-update-pending.json")
}
/// Persist verified replacement identity before changing the AppImage. A crash
/// between rename and saving the installation record can then be recovered.
pub(crate) fn prepare_commit(
    app: &AppRecord,
    staging: &Path,
    version: Option<String>,
) -> Result<()> {
    let saved = load()?.context("AppVault installation record is missing")?;
    ensure!(saved.app.path == app.path, "Self-update target changed");
    let pending = PendingCommit {
        path: app.path.clone(),
        previous_sha256: saved.sha256,
        next_sha256: hash(staging)?,
        version,
    };
    crate::storage::atomic_json(&pending_path(), &pending)
}

pub fn runtime_image() -> Option<PathBuf> {
    let root = fs::canonicalize(std::env::var_os("APPDIR")?).ok()?;
    let executable = fs::canonicalize(std::env::current_exe().ok()?).ok()?;
    if executable != fs::canonicalize(root.join("usr/bin/appvault")).ok()? {
        return None;
    }
    let image = fs::canonicalize(std::env::var_os("APPIMAGE")?).ok()?;
    image.is_file().then_some(image)
}
fn registry() -> PathBuf {
    crate::config::state_dir().join("self-installation.json")
}
fn load() -> Result<Option<Installation>> {
    match fs::read(registry()) {
        Ok(data) => Ok(Some(serde_json::from_slice(&data).context(
            "Cannot read AppVault installation record; original retained",
        )?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
/// Scanning excludes only this registered path, never files matched by app name.
pub fn installed_path() -> Option<PathBuf> {
    load().ok().flatten().map(|i| i.app.path)
}
fn hash(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 128 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(hex::encode(digest.finalize()))
}
pub(crate) fn verify_managed(app: &AppRecord) -> Result<()> {
    let installation = load()?.context("Install AppVault's AppImage before updating it")?;
    ensure!(
        installation.app.path == app.path && app.id == ID,
        "This is not the registered AppVault AppImage"
    );
    ensure!(
        app.source.as_ref() == Some(&source()),
        "AppVault updates must use the built-in release source"
    );
    ensure!(
        hash(&app.path)? == installation.sha256,
        "The installed AppVault file changed outside AppVault. Use Install / repair launcher to register the current AppImage again."
    );
    Ok(())
}
fn source() -> UpdateSource {
    UpdateSource {
        kind: SourceKind::GitHub,
        url: REPOSITORY.into(),
        verified: true,
        asset_pattern: String::new(),
        version: None,
        checksum: None,
        release_tag: None,
        signing_fingerprint: None,
    }
}
fn record(path: &Path, version: Option<String>) -> Result<AppRecord> {
    let stat = fs::symlink_metadata(path)?;
    ensure!(
        path.is_absolute() && stat.is_file() && !stat.file_type().is_symlink(),
        "Expected a regular AppVault AppImage"
    );
    let info = crate::appimage::validate(path)?;
    let entries = crate::desktop::find(
        &crate::desktop::index_in(&crate::desktop::application_dirs()),
        path,
    );
    Ok(AppRecord {
        id: ID.into(),
        path: path.into(),
        size: stat.len(),
        modified_ns: updater::modified_ns(&stat),
        device: stat.dev(),
        inode: stat.ino(),
        executable: stat.permissions().mode() & 0o111 != 0,
        metadata: Metadata {
            name: "AppVault".into(),
            version,
            architecture: info.architecture,
            format: info.format,
            repository: Some(REPOSITORY.into()),
            website: Some(REPOSITORY.into()),
            ..Default::default()
        },
        managed_desktop_entries: entries
            .iter()
            .filter(|p| crate::desktop::is_owned(p))
            .cloned()
            .collect(),
        desktop_entries: entries,
        source: Some(source()),
        ..Default::default()
    })
}
pub fn status() -> Result<Status> {
    let mut result = Status {
        runtime_image: runtime_image(),
        ..Default::default()
    };
    if let Some(mut saved) = load()?
        && saved.app.path.exists()
    {
        if hash(&saved.app.path)? != saved.sha256 {
            let bytes = fs::read(pending_path()).context("AppVault changed outside the manager and no self-update recovery record is available")?;
            let pending: PendingCommit = serde_json::from_slice(&bytes)?;
            ensure!(
                pending.path == saved.app.path
                    && pending.previous_sha256 == saved.sha256
                    && hash(&pending.path)? == pending.next_sha256,
                "AppVault file differs from its verified self-update; original registration retained"
            );
            save(record(&pending.path, pending.version)?)?;
            saved = load()?.context("Self-update recovery did not persist")?;
        }
        verify_managed(&saved.app)?;
        let mut app = record(&saved.app.path, saved.app.metadata.version.clone())?;
        app.update_state = saved.app.update_state;
        app.release = saved.app.release;
        app.checked_at = saved.app.checked_at;
        app.retry_after = saved.app.retry_after;
        app.retry_host = saved.app.retry_host;
        app.error = saved.app.error;
        app.asset_hint = saved.app.asset_hint;
        result.restart_required = app.metadata.version.as_deref().is_some_and(|v| {
            providers::compare_versions(v, env!("CARGO_PKG_VERSION"))
                != Some(std::cmp::Ordering::Equal)
        });
        result.can_rollback = !updater::backups(&app).is_empty();
        result.installed = Some(app);
    }
    Ok(result)
}
fn save(app: AppRecord) -> Result<()> {
    updater::assert_current(&app)?;
    let installation = Installation {
        sha256: hash(&app.path)?,
        app,
    };
    updater::assert_current(&installation.app)?;
    crate::storage::atomic_json(&registry(), &installation)?;
    if let Ok(bytes) = fs::read(pending_path())
        && let Ok(pending) = serde_json::from_slice::<PendingCommit>(&bytes)
        && pending.path == installation.app.path
        && pending.next_sha256 == installation.sha256
    {
        fs::remove_file(pending_path())?;
        fs::File::open(crate::config::state_dir())?.sync_all()?;
    }
    Ok(())
}

pub fn install(config: &Config) -> Result<Status> {
    let image = runtime_image()
        .context("Use the AppImage release to install AppVault into your Applications folder")?;
    install_image(&image, config)?;
    status()
}
/// Install a confirmed AppVault package. The GUI uses the running runtime's path.
pub fn install_image(image: &Path, config: &Config) -> Result<()> {
    let _lock = updater::AppLock::acquire(ID)?;
    fs::create_dir_all(&config.directory)?;
    let directory = fs::canonicalize(&config.directory)?;
    let metadata =
        crate::metadata::inspect(image, &crate::config::cache_dir().join("self-icons"), ID)?;
    ensure!(
        metadata.name == "AppVault",
        "The running package does not identify itself as AppVault"
    );
    let source_app = record(
        image,
        metadata
            .version
            .or_else(|| Some(env!("CARGO_PKG_VERSION").into())),
    )?;
    updater::validate_replacement(&source_app, image)?;
    ensure!(
        source_app.metadata.architecture
            == match std::env::consts::ARCH {
                "x86" => "i686",
                arch => arch,
            },
        "The AppVault package architecture differs from the running application"
    );
    let previous = load()?;
    let registered = previous
        .as_ref()
        .filter(|i| i.app.path.parent() == Some(directory.as_path()) && i.app.path.exists());
    // Do not break an external manager's launcher by moving its executable.
    if image.parent() != Some(directory.as_path()) {
        ensure!(
            source_app
                .desktop_entries
                .iter()
                .all(|p| crate::desktop::is_owned(p)),
            "This AppVault download already has a launcher managed by another tool. It was left at its original path; use that tool to relocate it."
        );
    }
    let (path, version) = if let Some(existing) = registered {
        // Reopening a stale download must not downgrade an already updated copy.
        if image == existing.app.path {
            (image.into(), source_app.metadata.version.clone())
        } else {
            verify_managed(&existing.app)?;
            ensure!(
                hash(image)? == hash(&existing.app.path)?,
                "Another AppVault version is already installed at {}. Open that installed version; this download was left unchanged.",
                existing.app.path.display()
            );
            (
                existing.app.path.clone(),
                existing.app.metadata.version.clone(),
            )
        }
    } else if image.parent() == Some(directory.as_path()) {
        (image.into(), source_app.metadata.version.clone())
    } else {
        let path = directory.join("AppVault.AppImage");
        if path.exists() {
            ensure!(
                hash(&path)? == hash(image)?,
                "{} already exists and differs from this download. It was not overwritten.",
                path.display()
            );
        } else {
            let mut temporary = tempfile::Builder::new()
                .prefix(".appvault-install-")
                .tempfile_in(&directory)?;
            std::io::copy(&mut fs::File::open(image)?, temporary.as_file_mut())?;
            updater::assert_current(&source_app)?;
            ensure!(
                hash(temporary.path())? == hash(image)?,
                "AppVault changed while copying; installation cancelled"
            );
            temporary
                .as_file()
                .set_permissions(fs::Permissions::from_mode(
                    (fs::metadata(image)?.permissions().mode() & 0o777) | 0o100,
                ))?;
            temporary.as_file().sync_all()?;
            temporary.persist_noclobber(&path)?;
            fs::File::open(&directory)?.sync_all()?;
        }
        (path, source_app.metadata.version.clone())
    };
    // Commit the installation and launcher before removing the original file.
    // Staging in the destination also works when Downloads is another filesystem.
    save(record(&path, version.clone())?)?;
    let entry = crate::desktop::integrate_appvault(&path, version.as_deref().unwrap_or(""))?;
    save(record(&path, version)?)?;
    if image != path {
        for old_entry in &source_app.desktop_entries {
            if old_entry != &entry && old_entry.exists() {
                crate::desktop::remove_owned(old_entry)?;
            }
        }
        updater::assert_current(&source_app)?;
        ensure!(
            hash(image)? == hash(&path)?,
            "Original AppVault changed during installation; the original was retained"
        );
        fs::remove_file(image).with_context(|| {
            format!(
                "AppVault is installed at {}, but its original download could not be removed",
                path.display()
            )
        })?;
        if let Some(parent) = image.parent() {
            fs::File::open(parent)?.sync_all()?;
        }
    }
    Ok(())
}

pub async fn check(client: &reqwest::Client, prerelease: bool) -> Result<Status> {
    let mut result = tokio::task::spawn_blocking(status).await??;
    let app = result
        .installed
        .as_mut()
        .context("Install AppVault's AppImage before checking for its updates")?;
    providers::check(client, app, prerelease).await;
    let saved = app.clone();
    tokio::task::spawn_blocking(move || save(saved)).await??;
    Ok(result)
}
pub async fn update(
    client: &reqwest::Client,
    config: &Config,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(updater::Progress) + Send + Sync + 'static,
) -> Result<Status> {
    let state = tokio::task::spawn_blocking(status).await??;
    let app = state
        .installed
        .context("Install AppVault's AppImage before updating it")?;
    providers::ensure_retry_allowed(&app)?;
    let release = tokio::select! {
        result = providers::resolve_for_app(client, &app, config.prerelease) => result?,
        _ = updater::wait_cancel(cancel.clone()) => anyhow::bail!("Download cancelled"),
    };
    if let Some(installed) = &app.metadata.version {
        ensure!(
            providers::compare_versions(&release.version, installed)
                == Some(std::cmp::Ordering::Greater),
            "No newer AppVault release is available"
        );
    }
    ensure!(
        release.checksum.is_some() || release.signature_url.is_some(),
        "The AppVault release has no published checksum or signature; refusing an unchecked self-update"
    );
    updater::update_self(client, &app, &release, config, cancel, progress).await?;
    let path = app.path;
    tokio::task::spawn_blocking(move || {
        let mut app = record(&path, Some(release.version.clone()))?;
        app.update_state = UpdateState::UpToDate;
        app.checked_at = Some(updater::now());
        save(app)?;
        crate::desktop::integrate_appvault(&path, &release.version)?;
        status()
    })
    .await?
}

pub fn rollback(config: &Config) -> Result<Status> {
    let state = status()?;
    let app = state.installed.context("AppVault is not installed")?;
    updater::rollback_self(&app, config)?;
    let metadata = crate::metadata::inspect(
        &app.path,
        &crate::config::cache_dir().join("self-icons"),
        ID,
    )?;
    let version = metadata.version;
    save(record(&app.path, version.clone())?)?;
    crate::desktop::integrate_appvault(&app.path, version.as_deref().unwrap_or(""))?;
    status()
}
