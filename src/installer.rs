//! Explicit new installations from a repository; never overwrite an existing image.
use crate::{
    config::Config,
    model::{AppRecord, Metadata, Release, SourceKind, UpdateSource, UpdateState},
    updater::{Progress, ProgressStage},
};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub const ID: &str = "github-install";

#[derive(Clone, Debug)]
pub struct InstallPlan {
    pub source: UpdateSource,
    pub release: Release,
    pub architecture: String,
    pub directory: PathBuf,
    pub prerelease: bool,
}
impl InstallPlan {
    pub fn path(&self) -> Result<PathBuf> {
        ensure!(
            safe_filename(&self.release.asset_name),
            "Unsafe AppImage filename in release"
        );
        Ok(self.directory.join(&self.release.asset_name))
    }
    pub fn matches(&self, config: &Config) -> bool {
        self.directory == config.directory && self.prerelease == config.prerelease
    }
    pub fn already_installed(&self, apps: &[AppRecord]) -> bool {
        let mut candidate = AppRecord {
            source: Some(self.source.clone()),
            metadata: Metadata {
                architecture: self.architecture.clone(),
                ..Default::default()
            },
            ..Default::default()
        };
        crate::providers::remember_asset(&mut candidate, &self.release);
        apps.iter().any(|app| {
            self.path().is_ok_and(|path| path == app.path)
                || candidate.asset_hint.as_ref().is_some_and(|hint| {
                    app.asset_hint.as_ref().is_some_and(|old| {
                        hint.source_kind == old.source_kind
                            && hint.source_url == old.source_url
                            && hint.family == old.family
                    })
                })
        })
    }
}

pub struct InstallOutcome {
    pub app: AppRecord,
    pub warnings: Vec<String>,
}

pub fn architecture() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "x86" => Ok("i686"),
        arch @ ("x86_64" | "aarch64" | "arm" | "riscv64") => Ok(arch),
        _ => anyhow::bail!("This system architecture is not supported for AppImage installation"),
    }
}

pub fn safe_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 240
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
        && Path::new(name).components().count() == 1
        && Path::new(name)
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("appimage"))
}

pub async fn inspect_repository(
    client: &reqwest::Client,
    url: &str,
    pattern: &str,
    config: &Config,
) -> Result<InstallPlan> {
    let source = UpdateSource {
        kind: SourceKind::GitHub,
        url: url.trim().into(),
        // The user explicitly supplied this repository and reviews its asset before installation.
        verified: true,
        asset_pattern: pattern.into(),
        version: None,
        checksum: None,
        release_tag: None,
        signing_fingerprint: None,
    };
    inspect_source(client, source, config, None).await
}

pub fn normalize_source(mut source: UpdateSource) -> Result<UpdateSource> {
    let mut url = crate::providers::https(source.url.trim())?;
    match source.kind {
        SourceKind::GitHub => url = crate::providers::github::repository_url(source.url.trim())?,
        SourceKind::GitLab => {
            let project = url
                .path()
                .trim_matches('/')
                .trim_end_matches(".git")
                .to_owned();
            ensure!(
                project.split('/').count() >= 2
                    && project
                        .split('/')
                        .all(|part| !part.is_empty() && !matches!(part, "." | ".."))
                    && !project.contains("/-/")
                    && !project.ends_with("/releases"),
                "Use a GitLab project URL"
            );
            url.set_path(&project);
            url.set_query(None);
            url.set_fragment(None);
        }
        SourceKind::Direct => {}
        _ => anyhow::bail!("New installations support GitHub, GitLab, and direct HTTPS AppImages"),
    }
    source.url = url.to_string();
    Ok(source)
}

pub async fn inspect_source(
    client: &reqwest::Client,
    source: UpdateSource,
    config: &Config,
    name: Option<&str>,
) -> Result<InstallPlan> {
    let source = normalize_source(source)?;
    ensure!(source.verified, "Confirm the download source first");
    let architecture = architecture()?.to_owned();
    let context = AppRecord {
        source: Some(source.clone()),
        metadata: Metadata {
            name: name.unwrap_or_default().into(),
            architecture: architecture.clone(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut release =
        crate::providers::resolve_for_app(client, &context, config.prerelease).await?;
    if source.kind == SourceKind::Direct && !safe_filename(&release.asset_name) {
        release =
            crate::providers::direct::inspect_endpoint(client, &source, &architecture).await?;
    }
    let plan = InstallPlan {
        source,
        release,
        architecture,
        directory: config.directory.clone(),
        prerelease: config.prerelease,
    };
    let path = plan.path()?;
    ensure!(
        !path.try_exists()?,
        "{} already exists. Update it from your library instead.",
        path.display()
    );
    Ok(plan)
}

pub async fn install(
    client: &reqwest::Client,
    plan: InstallPlan,
    config: &Config,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(Progress) + Send + Sync + 'static,
) -> Result<InstallOutcome> {
    ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
    ensure!(
        plan.matches(config),
        "Settings changed. Find the AppImage again before installing."
    );
    ensure!(plan.source.verified, "Confirm the download source first");
    normalize_source(plan.source.clone())?;
    ensure!(
        plan.architecture == architecture()?,
        "The AppImage is for another architecture"
    );
    let path = plan.path()?;
    let lock = crate::updater::AppLock::acquire(&crate::storage::id_for_path(&path))?;
    ensure!(
        fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "The destination already exists or cannot be inspected. Use the library to update it."
    );
    let directory = plan.directory.clone();
    tokio::task::spawn_blocking(move || fs::create_dir_all(directory)).await??;
    let app = AppRecord {
        id: crate::storage::id_for_path(&path),
        path,
        source: Some(plan.source),
        metadata: Metadata {
            architecture: plan.architecture,
            ..Default::default()
        },
        ..Default::default()
    };
    let staging =
        crate::updater::download_validated(client, &app, &plan.release, cancel.clone(), &progress)
            .await?;
    tokio::task::spawn_blocking(move || {
        let _lock = lock;
        commit(app, plan.release, staging, &cancel, &progress)
    })
    .await?
}

fn commit(
    mut app: AppRecord,
    release: Release,
    staging: tempfile::NamedTempFile,
    cancel: &AtomicBool,
    progress: &impl Fn(Progress),
) -> Result<InstallOutcome> {
    ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
    let icons = tempfile::tempdir()?;
    let fallback = staging
        .path()
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    app.metadata = std::panic::catch_unwind(|| {
        crate::metadata::inspect(staging.path(), icons.path(), &app.id)
    })
    .map_err(|_| anyhow::anyhow!("Malformed AppImage metadata"))??;
    if app.metadata.name == fallback {
        app.metadata.name = app
            .path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
    }
    if app.metadata.version.is_none() && !release.version.trim().is_empty() {
        crate::metadata::set_release_version(&mut app.metadata, release.version.clone());
    }
    staging
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    staging.as_file().sync_all()?;
    let stat = staging.as_file().metadata()?;
    ensure!(!cancel.load(Ordering::Relaxed), "Download cancelled");
    // From here the durable commit and desktop registration finish together.
    progress(Progress {
        stage: ProgressStage::Integrating,
        downloaded: stat.len(),
        total: Some(stat.len()),
        phase: "Integrating with desktop".into(),
        ..Default::default()
    });
    // persist_noclobber also protects against files/symlinks created during the download.
    staging
        .persist_noclobber(&app.path)
        .map_err(|e| e.error)
        .context("Cannot save AppImage; the destination may already exist")?;
    let mut warnings = vec![];
    if let Err(e) = fs::File::open(app.path.parent().context("Missing destination directory")?)
        .and_then(|f| f.sync_all())
    {
        warnings.push(format!(
            "AppImage saved, but directory could not be synced: {e}"
        ));
    }
    if let Some(icon) = app.metadata.icon.take() {
        let cached = crate::config::cache_dir()
            .join("icons")
            .join(format!("{}.png", app.id));
        let cache =
            fs::create_dir_all(cached.parent().unwrap()).and_then(|_| fs::copy(icon, &cached));
        match cache {
            Ok(_) => app.metadata.icon = Some(cached),
            Err(e) => warnings.push(format!("Icon could not be cached: {e}")),
        }
    }
    // The pre-commit fingerprint belongs to the same inode now at the destination.
    // Desktop integration errors retain the valid download and its remembered update source.
    app.size = stat.len();
    app.modified_ns = crate::updater::modified_ns(&stat);
    app.device = stat.dev();
    app.inode = stat.ino();
    app.executable = true;
    app.update_state = if app.metadata.version.is_some() {
        UpdateState::UpToDate
    } else {
        UpdateState::UnknownVersion
    };
    app.checked_at = Some(crate::updater::now());
    crate::providers::remember_asset(&mut app, &release);
    match crate::desktop::integrate(&app) {
        Ok(entry) => {
            if crate::desktop::is_owned(&entry) {
                app.managed_desktop_entries.push(entry.clone());
            }
            app.desktop_entries.push(entry);
        }
        Err(e) => warnings.push(format!("AppImage installed; desktop launcher could not be created: {e:#}. Use Create desktop entry to retry.")),
    }
    Ok(InstallOutcome { app, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_filenames_stay_inside_the_application_directory() {
        for name in [
            "../app.AppImage",
            "/app.AppImage",
            "sub/app.AppImage",
            "app\\bad.AppImage",
            "app\n.AppImage",
            "app.exe",
            ".",
            "..",
        ] {
            assert!(!safe_filename(name), "{name:?}");
        }
        assert!(safe_filename("An app-x86_64.aPpImAgE"));
    }
}
