use crate::{config::Config, model::AppRecord};
use anyhow::{Context, Result};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant, UNIX_EPOCH},
};

pub struct ScanResult {
    pub apps: Vec<AppRecord>,
    pub warnings: Vec<String>,
}
pub fn candidates(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = vec![];
    for entry in fs::read_dir(dir).with_context(|| format!("Cannot scan {}", dir.display()))? {
        let entry = entry?;
        // Immediate children only. A symlink to a regular file is allowed; directories are never traversed.
        if !entry.path().is_file() {
            continue;
        }
        if entry
            .path()
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("appimage"))
        {
            out.push(entry.path());
        }
    }
    out.sort();
    Ok(out)
}
pub fn scan(config: &Config, old: &[AppRecord], icons: &Path, force: bool) -> Result<ScanResult> {
    let paths = candidates(&config.directory)?;
    scan_paths(paths, old, icons, force, config.auto_integrate)
}

pub(crate) fn scan_paths(
    paths: impl IntoIterator<Item = PathBuf>,
    old: &[AppRecord],
    icons: &Path,
    force: bool,
    auto_integrate: bool,
) -> Result<ScanResult> {
    let index = crate::desktop::index_in(&crate::desktop::application_dirs());
    let mut apps = vec![];
    let mut warnings = vec![];
    let self_image = crate::self_manage::installed_path();
    for path in paths {
        if self_image
            .as_ref()
            .is_some_and(|p| fs::canonicalize(&path).ok().as_ref() == Some(p))
        {
            continue;
        }
        let stat = match fs::metadata(&path) {
            Ok(s) => s,
            Err(e) => {
                warnings.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let modified_ns = stat
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let cached = old.iter().find(|a| a.path == path).or_else(|| {
            old.iter()
                .find(|a| a.device == stat.dev() && a.inode == stat.ino())
        });
        let same_path = cached.is_some_and(|a| a.path == path);
        let mut app = cached.cloned().unwrap_or_default();
        let id = cached
            .map(|a| a.id.clone())
            .unwrap_or_else(|| crate::storage::id_for_path(&path));
        let filename_name = path.file_stem().unwrap_or_default().to_string_lossy();
        let legacy_filename_fallback =
            !app.metadata.name_from_filename && app.metadata.name == filename_name;
        let inspect = || {
            std::panic::catch_unwind(|| crate::metadata::inspect(&path, icons, &id))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("malformed filesystem")))
        };
        if force
            || cached.is_none()
            || legacy_filename_fallback
            || app.size != stat.len()
            || app.modified_ns != modified_ns
            || app.inode != stat.ino()
        {
            match inspect() {
                Ok(mut m) => {
                    if (m.version.is_none() || m.version_from_filename)
                        && cached.is_some_and(|a| {
                            !a.metadata.version_from_filename
                                && a.modified_ns == modified_ns
                                && a.inode == stat.ino()
                                && a.size == stat.len()
                        })
                        && let Some(version) = cached.and_then(|a| a.metadata.version.clone())
                    {
                        crate::metadata::set_release_version(&mut m, version);
                    }
                    app.metadata = m;
                }
                Err(e) => {
                    warnings.push(format!("{}: {e:#}", path.display()));
                    continue;
                }
            }
            app.release = None;
            app.asset_choices.clear();
            if cached.is_none()
                || app.size != stat.len()
                || app.modified_ns != modified_ns
                || app.inode != stat.ino()
            {
                app.asset_hint = None;
            }
            app.checked_at = None;
            if app.source.as_ref().is_some_and(|s| s.verified) {
                app.update_state = crate::model::UpdateState::Failed;
                app.error = Some("The application changed. Check for updates again.".into());
            }
        } else if app.metadata.icon.as_ref().is_some_and(|p| !p.is_file()) {
            // Cache eviction is not an AppImage change. Keep the last update check and version.
            match inspect().and_then(|m| m.icon.context("could not extract embedded icon")) {
                Ok(icon) => app.metadata.icon = Some(icon),
                Err(e) => warnings.push(format!("{}: icon recovery failed: {e:#}", path.display())),
            }
        }
        let after = fs::metadata(&path)?;
        if after.len() != stat.len()
            || after.ino() != stat.ino()
            || crate::updater::modified_ns(&after) != modified_ns
        {
            warnings.push(format!(
                "{} changed during inspection; waiting for the next scan",
                path.display()
            ));
            continue;
        }
        app.executable = stat.permissions().mode() & 0o111 != 0;
        app.id = id;
        app.path = path;
        app.size = stat.len();
        app.modified_ns = modified_ns;
        app.device = stat.dev();
        app.inode = stat.ino();
        crate::metadata::fill_filename_version(&mut app.metadata, &app.path);
        if app.update_state == crate::model::UpdateState::UnknownVersion
            && let Some(release) = &app.release
        {
            app.update_state =
                crate::providers::version_state(app.metadata.version.as_deref(), &release.version);
        }
        app.desktop_entries = crate::desktop::find(&index, &app.path);
        // On rename only remove entries we own; leave other managers' entries untouched.
        if !same_path && let Some(previous) = cached {
            for entry in &previous.desktop_entries {
                if crate::desktop::is_owned(entry)
                    && let Err(e) = crate::desktop::remove_owned(entry)
                {
                    warnings.push(e.to_string());
                }
            }
        }
        if app.source.is_none() {
            app.source = crate::providers::discover(&app.metadata);
        }
        if app.source.as_ref().is_some_and(|s| !s.verified) {
            app.update_state = crate::model::UpdateState::NeedsConfirmation;
        }
        if auto_integrate && !app.integrated() {
            match crate::desktop::integrate(&app) {
                Ok(p) => app.desktop_entries.push(p),
                Err(e) => {
                    warnings.push(format!("{}: integration failed: {e:#}", app.metadata.name))
                }
            }
        }
        app.managed_desktop_entries = app
            .desktop_entries
            .iter()
            .filter(|p| crate::desktop::is_owned(p))
            .cloned()
            .collect();
        apps.push(app);
    }
    // External desktop entries are retained even after the AppImage disappears.
    for removed in old.iter().filter(|a| {
        !a.path.exists()
            && !apps
                .iter()
                .any(|b| b.path == a.path || (b.device == a.device && b.inode == a.inode))
    }) {
        for p in &removed.desktop_entries {
            if crate::desktop::is_owned(p)
                && let Err(e) = crate::desktop::remove_owned(p)
            {
                warnings.push(e.to_string());
            }
        }
    }
    Ok(ScanResult { apps, warnings })
}

pub fn watch(
    directory: &Path,
    trigger: impl Fn() + Send + 'static,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<std::thread::JoinHandle<()>> {
    use notify::{RecursiveMode, Watcher};
    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res
            && !matches!(event.kind, notify::EventKind::Access(_))
        {
            let _ = tx.send(());
        }
    })?;
    watcher.watch(directory, RecursiveMode::NonRecursive)?;
    Ok(std::thread::spawn(move || {
        let _watcher = watcher;
        let mut dirty = None;
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            if rx.recv_timeout(Duration::from_millis(150)).is_ok() {
                dirty = Some(Instant::now());
            }
            if dirty.is_some_and(|t| t.elapsed() >= Duration::from_millis(600)) {
                dirty = None;
                trigger();
            }
        }
    }))
}
