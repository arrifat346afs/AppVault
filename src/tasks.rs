//! One coordinator owns state. Slow work runs on bounded background workers.
use crate::{
    config::Config,
    model::{AppRecord, Release, UpdateSource, UpdateState},
    storage::Database,
    updater::Progress,
};
use anyhow::{Context, Result};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub enum Command {
    Scan(bool),
    Check(Option<String>),
    Update(String),
    Download(String, UpdateSource),
    UpdateAll,
    Cancel(String),
    Integrate(String),
    Launch(String, bool),
    Rollback(String),
    Remove(String, Vec<PathBuf>),
    SetSource(String, Option<UpdateSource>),
    SaveConfig(Config),
    ClearCache,
    OpenLocation(String),
    OpenUrl(String),
    OpenFolder(PathBuf),
    LoadIcon(String, PathBuf),
    Shutdown,
    SelfManage(SelfTask),
    DismissSelfInstall,
    FindSource(UpdateSource, Option<String>),
    InstallGithub(Box<crate::installer::InstallPlan>),
    LoadCatalog(bool),
    CatalogIcon(String, String),
    CatalogScreenshot(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelfTask {
    Refresh,
    Install,
    Check,
    Update,
    Rollback,
}
pub enum Event {
    Snapshot(Vec<AppRecord>),
    Scanning(bool),
    Config(Config),
    Notice(String, bool),
    Progress(String, Progress),
    Finished(String),
    Icon(String, Vec<u8>, [usize; 2]),
    SelfStatus(Box<crate::self_manage::Status>),
    SelfBusy(bool),
    GithubResult(Result<Box<crate::installer::InstallPlan>, GithubError>),
    GithubInstalled(bool),
    Catalog(Result<Box<crate::catalog::Catalog>, String>, bool),
    CatalogIcon(String, Result<(Vec<u8>, [usize; 2]), String>),
    CatalogScreenshot(String, Result<(Vec<u8>, [usize; 2]), String>),
}
pub struct GithubError {
    pub message: String,
    pub choices: Vec<crate::model::AssetChoice>,
}
enum Done {
    Scan(Result<crate::scanner::ScanResult>),
    Check(Box<AppRecord>),
    Action(String, Result<String>, bool, Option<Box<Release>>),
    SelfAction(SelfTask, Result<Box<crate::self_manage::Status>>),
    GithubProbe(Result<Box<crate::installer::InstallPlan>>),
    GithubInstall(Result<Box<crate::installer::InstallOutcome>>),
    Catalog(Result<Box<crate::catalog::Catalog>>, bool),
    CatalogIcon(String, Result<(Vec<u8>, [usize; 2])>),
    CatalogScreenshot(String, Result<(Vec<u8>, [usize; 2])>),
}

#[derive(Clone)]
struct Emitter {
    tx: mpsc::Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
}
impl Emitter {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        (self.wake)();
    }
}
pub struct Backend {
    pub tx: mpsc::Sender<Command>,
    pub rx: mpsc::Receiver<Event>,
    join: Option<std::thread::JoinHandle<()>>,
    _instance: std::fs::File,
}
impl Backend {
    pub fn start(config: Config, wake: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        Self::with_client(config, wake, crate::providers::client()?)
    }
    /// Supply a client for environments with a custom certificate store or test server.
    pub fn with_client(
        config: Config,
        wake: impl Fn() + Send + Sync + 'static,
        client: reqwest::Client,
    ) -> Result<Self> {
        config.validate()?;
        if config.auto_discover {
            std::fs::create_dir_all(&config.directory)
                .context("Cannot create application directory")?;
        }
        std::fs::create_dir_all(crate::config::state_dir())?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(crate::config::state_dir().join("instance.lock"))?;
        fs2::FileExt::try_lock_exclusive(&file).context("AppVault is already running")?;
        let path = crate::config::state_dir().join("library.json");
        let db = Database::load(&path)?;
        let (tx, rx) = mpsc::channel();
        let (etx, erx) = mpsc::channel();
        let emitter = Emitter {
            tx: etx,
            wake: Arc::new(wake),
        };
        let self_tx = tx.clone();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(4)
            .enable_all()
            .build()?;
        let join = std::thread::spawn(move || {
            coordinate(config, db, (rx, self_tx), emitter, path, rt, client)
        });
        Ok(Self {
            tx,
            rx: erx,
            join: Some(join),
            _instance: file,
        })
    }
    pub fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }
}
impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn coordinate(
    mut config: Config,
    mut db: Database,
    channels: (mpsc::Receiver<Command>, mpsc::Sender<Command>),
    emit: Emitter,
    path: PathBuf,
    rt: tokio::runtime::Runtime,
    client: reqwest::Client,
) {
    let (rx, self_tx) = channels;
    let (done_tx, done_rx) = mpsc::channel();
    let mut pending_auto = HashSet::new();
    let mut pending_checks = HashSet::new();
    let mut busy: HashMap<String, Arc<AtomicBool>> = HashMap::new();
    let mut checking = HashSet::new();
    let mut known_versions: HashMap<String, Option<String>> = HashMap::new();
    let mut managed_hints = HashMap::new();
    let mut pending_self_task = None;
    let mut pending_github_install = None;
    let mut self_check_record = None;
    let mut scanning = false;
    let mut pending_scan = config.auto_discover;
    let mut force_scan = false;
    let mut watch_stop = Arc::new(AtomicBool::new(false));
    let mut watcher = None;
    let mut rewatch = true;
    let mut last_schedule = Instant::now() - Duration::from_secs(60);
    let mut dirty = false;
    let mut download_limit = Arc::new(tokio::sync::Semaphore::new(config.download_concurrency));
    let check_limit = Arc::new(tokio::sync::Semaphore::new(4));
    let icon_limit = Arc::new(tokio::sync::Semaphore::new(4));
    let mut catalog_loading = false;
    let mut catalog_icons = HashSet::new();
    emit.send(Event::Snapshot(db.apps.clone()));
    let _ = self_tx.send(Command::SelfManage(SelfTask::Refresh));
    loop {
        if rewatch {
            watch_stop.store(true, Ordering::Relaxed);
            watcher.take();
            watch_stop = Arc::new(AtomicBool::new(false));
            if config.monitor && config.auto_discover {
                let tx = self_tx.clone();
                match crate::scanner::watch(&config.directory,move || {let _=tx.send(Command::Scan(false));},watch_stop.clone()) {
                    Ok(w)=>watcher=Some(w),Err(e)=>emit.send(Event::Notice(format!("Directory monitoring unavailable: {e}. Use Rescan, or create the directory and save Settings again."),true)),
                }
            }
            rewatch = false;
        }
        if pending_scan && !scanning && busy.is_empty() && pending_github_install.is_none() {
            scanning = true;
            pending_scan = false;
            emit.send(Event::Scanning(true));
            let old = db.apps.clone();
            let c = config.clone();
            let tx = done_tx.clone();
            let force = force_scan;
            force_scan = false;
            rt.spawn_blocking(move || {
                let r = crate::scanner::scan(
                    &c,
                    &old,
                    &crate::config::cache_dir().join("icons"),
                    force,
                );
                let _ = tx.send(Done::Scan(r));
            });
        }
        while let Ok(done) = done_rx.try_recv() {
            match done {
                Done::Catalog(result, refreshing) => {
                    catalog_loading = refreshing;
                    emit.send(Event::Catalog(
                        result.map_err(|e| format!("{e:#}")),
                        refreshing,
                    ));
                }
                Done::CatalogIcon(id, result) => {
                    catalog_icons.remove(&id);
                    emit.send(Event::CatalogIcon(id, result.map_err(|e| format!("{e:#}"))));
                }
                Done::CatalogScreenshot(url, result) => {
                    emit.send(Event::CatalogScreenshot(
                        url,
                        result.map_err(|e| format!("{e:#}")),
                    ));
                }
                Done::GithubProbe(result) => {
                    busy.remove(crate::installer::ID);
                    emit.send(Event::Finished(crate::installer::ID.into()));
                    let result = result.and_then(|plan| {
                        anyhow::ensure!(
                            !plan.already_installed(&db.apps),
                            "This AppImage is already installed. Check for updates in your library."
                        );
                        Ok(plan)
                    });
                    emit.send(Event::GithubResult(result.map_err(|error| {
                        GithubError {
                            message: format!("{error:#}"),
                            choices: error
                                .downcast_ref::<crate::providers::AssetSelectionError>()
                                .map(|e| e.choices.clone())
                                .unwrap_or_default(),
                        }
                    })));
                }
                Done::GithubInstall(result) => {
                    busy.remove(crate::installer::ID);
                    emit.send(Event::Finished(crate::installer::ID.into()));
                    match result {
                        Ok(outcome) => {
                            let name = outcome.app.metadata.name.clone();
                            let integrated = outcome.app.integrated();
                            db.apps.retain(|app| app.path != outcome.app.path);
                            db.apps.push(outcome.app);
                            dirty = true;
                            emit.send(Event::GithubInstalled(true));
                            emit.send(Event::Notice(
                                format!(
                                    "{name} installed{}",
                                    if integrated { " and integrated" } else { "" }
                                ),
                                false,
                            ));
                            if !outcome.warnings.is_empty() {
                                emit.send(Event::Notice(outcome.warnings.join("\n"), true));
                            }
                        }
                        Err(error) => {
                            let message = format!("{error:#}");
                            emit.send(Event::GithubInstalled(false));
                            emit.send(Event::GithubResult(Err(GithubError {
                                message: message.clone(),
                                choices: vec![],
                            })));
                            emit.send(Event::Notice(message, true));
                        }
                    }
                }
                Done::SelfAction(task, result) => {
                    busy.remove(crate::self_manage::ID);
                    emit.send(Event::Finished(crate::self_manage::ID.into()));
                    emit.send(Event::SelfBusy(false));
                    match result {
                        Ok(status) => {
                            self_check_record = status.installed.clone();
                            let auto_check = matches!(
                                task,
                                SelfTask::Refresh | SelfTask::Install | SelfTask::Rollback
                            ) && config.auto_check
                                && status.installed.as_ref().is_some_and(|a| {
                                    a.checked_at.is_none_or(|t| {
                                        crate::updater::now().saturating_sub(t)
                                            >= config.check_interval_hours as u64 * 3600
                                    })
                                });
                            if task == SelfTask::Install {
                                config.self_install_prompt_dismissed = true;
                                if let Err(e) = config.save() {
                                    emit.send(Event::Notice(format!("AppVault installed; preference could not be saved: {e:#}"), true));
                                }
                                emit.send(Event::Config(config.clone()));
                                emit.send(Event::Notice("AppVault installed in Applications with its desktop launcher. Open it from your application menu next time.".into(), false));
                            }
                            if matches!(
                                task,
                                SelfTask::Install | SelfTask::Update | SelfTask::Rollback
                            ) {
                                pending_scan = true;
                            }
                            if matches!(task, SelfTask::Update | SelfTask::Rollback) {
                                emit.send(Event::Notice("AppVault's installed AppImage was updated. Close this window and reopen AppVault from your application menu.".into(), false));
                            }
                            emit.send(Event::SelfStatus(status));
                            if auto_check && pending_self_task.is_none() {
                                pending_self_task = Some(SelfTask::Check);
                            }
                        }
                        Err(e) => {
                            emit.send(Event::Notice(format!("AppVault: {e:#}"), true));
                            if task != SelfTask::Refresh && pending_self_task.is_none() {
                                pending_self_task = Some(SelfTask::Refresh);
                            }
                        }
                    }
                }
                Done::Scan(result) => {
                    scanning = false;
                    emit.send(Event::Scanning(false));
                    match result {
                        Ok(mut result) => {
                            for app in &mut result.apps {
                                if let Some(current) = db.apps.iter().find(|a| a.id == app.id) {
                                    app.source = current.source.clone();
                                    if current.modified_ns == app.modified_ns
                                        && current.inode == app.inode
                                        && current.size == app.size
                                    {
                                        app.update_state = current.update_state.clone();
                                        app.release = current.release.clone();
                                        app.checked_at = current.checked_at;
                                        app.retry_after = current.retry_after;
                                        app.retry_host = current.retry_host.clone();
                                        app.error = current.error.clone();
                                        app.asset_choices = current.asset_choices.clone();
                                        app.asset_hint = current.asset_hint.clone();
                                        if (app.metadata.version.is_none()
                                            || app.metadata.version_from_filename)
                                            && !current.metadata.version_from_filename
                                            && let Some(version) = current.metadata.version.clone()
                                        {
                                            crate::metadata::set_release_version(
                                                &mut app.metadata,
                                                version,
                                            );
                                        }
                                    }
                                }
                                if let Some(version) = known_versions.remove(&app.id) {
                                    let comparable = version.is_some();
                                    if (app.metadata.version.is_none()
                                        || app.metadata.version_from_filename)
                                        && let Some(version) = version
                                    {
                                        crate::metadata::set_release_version(
                                            &mut app.metadata,
                                            version,
                                        );
                                    }
                                    app.update_state = if comparable {
                                        UpdateState::UpToDate
                                    } else {
                                        UpdateState::UnknownVersion
                                    };
                                    app.error = None;
                                    app.release = None;
                                }
                                if let Some(hint) = managed_hints.remove(&app.id) {
                                    app.asset_hint = Some(hint);
                                }
                                if app.update_state == UpdateState::UnknownVersion
                                    && let Some(release) = &app.release
                                {
                                    app.update_state = crate::providers::version_state(
                                        app.metadata.version.as_deref(),
                                        &release.version,
                                    );
                                }
                            }
                            db.apps = result.apps;
                            managed_hints.retain(|id, _| db.apps.iter().any(|a| &a.id == id));
                            if !result.warnings.is_empty() {
                                emit.send(Event::Notice(result.warnings.join("\n"), true));
                            }
                            dirty = true;
                        }
                        Err(e) => emit.send(Event::Notice(format!("Scan failed: {e:#}"), true)),
                    }
                }
                Done::Check(app) => {
                    checking.remove(&app.id);
                    if let Some(current) = db.apps.iter_mut().find(|a| {
                        a.id == app.id && a.modified_ns == app.modified_ns && a.source == app.source
                    }) {
                        if current
                            .metadata
                            .version
                            .as_deref()
                            .is_none_or(|v| v.trim().is_empty())
                            || current.metadata.version_from_filename
                        {
                            current.metadata.version = app.metadata.version;
                            current.metadata.version_from_filename =
                                app.metadata.version_from_filename;
                            current.metadata.warnings = app.metadata.warnings;
                        }
                        current.update_state = app.update_state;
                        current.release = app.release;
                        current.error = app.error;
                        current.checked_at = app.checked_at;
                        current.retry_after = app.retry_after;
                        current.retry_host = app.retry_host;
                        current.asset_choices = app.asset_choices;
                        current.asset_hint = app.asset_hint;
                        if config.auto_install && current.update_state == UpdateState::Available {
                            pending_auto.insert(current.id.clone());
                        }
                        dirty = true;
                    }
                }
                Done::Action(id, result, rescan, installed_release) => {
                    busy.remove(&id);
                    emit.send(Event::Finished(id.clone()));
                    match result {
                        Ok(message) => {
                            if let Some(release) = installed_release {
                                let v = (!release.version.trim().is_empty())
                                    .then(|| release.version.clone());
                                known_versions.insert(id.clone(), v.clone());
                                if let Some(app) = db.apps.iter_mut().find(|a| a.id == id) {
                                    crate::providers::remember_asset(app, &release);
                                    app.asset_choices.clear();
                                    let comparable = v.is_some();
                                    if let Some(v) = v {
                                        crate::metadata::set_release_version(&mut app.metadata, v);
                                    }
                                    app.release = None;
                                    app.error = None;
                                    app.update_state = if comparable {
                                        UpdateState::UpToDate
                                    } else {
                                        UpdateState::UnknownVersion
                                    };
                                }
                            }
                            if rescan
                                && let Some(hint) = db
                                    .apps
                                    .iter()
                                    .find(|a| a.id == id)
                                    .and_then(|a| a.asset_hint.clone())
                            {
                                managed_hints.insert(id.clone(), hint);
                            }
                            emit.send(Event::Notice(message, false));
                        }
                        Err(e) => {
                            if (e
                                .downcast_ref::<crate::providers::rate_limit::RateLimited>()
                                .is_some()
                                || e.downcast_ref::<crate::providers::AssetSelectionError>()
                                    .is_some())
                                && let Some(app) = db.apps.iter_mut().find(|a| a.id == id)
                            {
                                crate::providers::record_check_error(app, &e);
                            }
                            emit.send(Event::Notice(format!("{e:#}"), true));
                        }
                    }
                    pending_scan |= rescan;
                    dirty = true;
                }
            }
        }
        if dirty {
            match db.save(&path) {
                Ok(()) => {}
                Err(e) => emit.send(Event::Notice(
                    format!("Could not save library: {e:#}"),
                    true,
                )),
            }
            emit.send(Event::Snapshot(db.apps.clone()));
            dirty = false;
        }
        if config.auto_check && !scanning && last_schedule.elapsed() > Duration::from_secs(60) {
            last_schedule = Instant::now();
            let interval = config.check_interval_hours as u64 * 3600;
            let now = crate::updater::now();
            if pending_self_task.is_none()
                && !busy.contains_key(crate::self_manage::ID)
                && self_check_record.as_ref().is_some_and(|app| {
                    crate::providers::retry_ready(app, now)
                        && (app.retry_after.is_some_and(|t| t <= now)
                            || app
                                .checked_at
                                .is_none_or(|t| now.saturating_sub(t) >= interval))
                })
            {
                pending_self_task = Some(SelfTask::Check);
            }
            for app in &db.apps {
                if app.source.as_ref().is_some_and(|s| s.verified)
                    && crate::providers::retry_ready(app, now)
                    && (app.retry_after.is_some_and(|t| t <= now)
                        || app
                            .checked_at
                            .is_none_or(|t| now.saturating_sub(t) >= interval))
                    && !checking.contains(&app.id)
                {
                    let _ = self_tx.send(Command::Check(Some(app.id.clone())));
                }
            }
        }
        let ready: Vec<String> = pending_checks
            .iter()
            .filter(|id| !checking.contains(*id) && !busy.contains_key(*id))
            .cloned()
            .collect();
        for id in ready {
            pending_checks.remove(&id);
            let _ = self_tx.send(Command::Check(Some(id)));
        }
        if !scanning && config.auto_install {
            for id in std::mem::take(&mut pending_auto) {
                let _ = self_tx.send(Command::Update(id));
            }
        }
        if !scanning
            && busy.is_empty()
            && pending_github_install.is_none()
            && let Some(task) = pending_self_task.take()
        {
            let _ = self_tx.send(Command::SelfManage(task));
        }
        // Read queued cancellations before starting an installation that was waiting for a scan.
        let command = if !scanning && busy.is_empty() && pending_github_install.is_some() {
            match rx.try_recv() {
                Ok(c) => c,
                Err(mpsc::TryRecvError::Empty) => {
                    Command::InstallGithub(pending_github_install.take().unwrap())
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        } else {
            match rx.recv_timeout(Duration::from_millis(80)) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        };
        match command {
            Command::LoadCatalog(force) => {
                if catalog_loading {
                    continue;
                }
                catalog_loading = true;
                let tx = done_tx.clone();
                let http = client.clone();
                rt.spawn(async move {
                    let cached = tokio::task::spawn_blocking(|| {
                        crate::catalog::read_cache(&crate::catalog::cache_path())
                    })
                    .await;
                    if let Ok(Ok(Some(cached))) = cached {
                        let now = crate::updater::now();
                        let refresh = force
                            || now.saturating_sub(cached.fetched_at) >= crate::catalog::MAX_AGE
                            || cached.fetched_at > now.saturating_add(300);
                        let _ = tx.send(Done::Catalog(Ok(Box::new(cached)), refresh));
                        if !refresh {
                            return;
                        }
                    }
                    let result = crate::catalog::fetch(&http).await.map(Box::new);
                    let _ = tx.send(Done::Catalog(result, false));
                });
            }
            Command::CatalogIcon(id, url) => {
                if !catalog_icons.insert(id.clone()) {
                    continue;
                }
                let tx = done_tx.clone();
                let http = client.clone();
                let limit = icon_limit.clone();
                rt.spawn(async move {
                    let result = async {
                        let _permit = limit.acquire().await?;
                        crate::catalog::load_icon(&http, &url).await
                    }
                    .await;
                    let _ = tx.send(Done::CatalogIcon(id, result));
                });
            }
            Command::CatalogScreenshot(url) => {
                let tx = done_tx.clone();
                let http = client.clone();
                let limit = icon_limit.clone();
                rt.spawn(async move {
                    let result = async {
                        let _permit = limit.acquire().await?;
                        crate::catalog::load_screenshot(&http, &url).await
                    }
                    .await;
                    let _ = tx.send(Done::CatalogScreenshot(url, result));
                });
            }
            Command::FindSource(source, name) => {
                if busy.contains_key(crate::installer::ID) || pending_github_install.is_some() {
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                busy.insert(crate::installer::ID.into(), cancel.clone());
                let tx = done_tx.clone();
                let c = config.clone();
                let http = client.clone();
                let limit = check_limit.clone();
                rt.spawn(async move {
                    let result = tokio::select! {
                        result = async {
                            let _permit = limit.acquire().await?;
                            crate::installer::inspect_source(&http, source, &c, name.as_deref()).await.map(Box::new)
                        } => result,
                        _ = crate::updater::wait_cancel(cancel) => Err(anyhow::anyhow!("Repository check cancelled")),
                    };
                    let _ = tx.send(Done::GithubProbe(result));
                });
            }
            Command::InstallGithub(plan) => {
                if busy.contains_key(crate::installer::ID) {
                    continue;
                }
                if scanning || !busy.is_empty() {
                    pending_github_install = Some(plan);
                    emit.send(Event::Progress(
                        crate::installer::ID.into(),
                        Progress {
                            phase: "Waiting for current tasks".into(),
                            ..Default::default()
                        },
                    ));
                    continue;
                }
                if !plan.matches(&config) || plan.already_installed(&db.apps) {
                    emit.send(Event::GithubResult(Err(GithubError {
                        message: "Settings or the library changed. Find the AppImage again before installing.".into(),
                        choices: vec![],
                    })));
                    emit.send(Event::Finished(crate::installer::ID.into()));
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                busy.insert(crate::installer::ID.into(), cancel.clone());
                emit.send(Event::Progress(
                    crate::installer::ID.into(),
                    Progress {
                        phase: "Preparing download".into(),
                        ..Default::default()
                    },
                ));
                let tx = done_tx.clone();
                let c = config.clone();
                let http = client.clone();
                let e = emit.clone();
                let limit = download_limit.clone();
                rt.spawn(async move {
                    let result = async {
                        let _permit = tokio::select! {
                            permit = limit.acquire() => permit?,
                            _ = crate::updater::wait_cancel(cancel.clone()) => anyhow::bail!("Download cancelled"),
                        };
                        crate::installer::install(&http, *plan, &c, cancel, move |progress| {
                            e.send(Event::Progress(crate::installer::ID.into(), progress));
                        }).await.map(Box::new)
                    }.await;
                    let _ = tx.send(Done::GithubInstall(result));
                });
            }
            Command::DismissSelfInstall => {
                config.self_install_prompt_dismissed = true;
                if let Err(e) = config.save() {
                    emit.send(Event::Notice(
                        format!("Could not save preference: {e:#}"),
                        true,
                    ));
                }
                emit.send(Event::Config(config.clone()));
            }
            Command::SelfManage(task) => {
                if busy.contains_key(crate::self_manage::ID) {
                    if !matches!(task, SelfTask::Refresh | SelfTask::Check) {
                        pending_self_task = Some(task);
                    }
                    continue;
                }
                if task != SelfTask::Refresh && (scanning || !busy.is_empty()) {
                    pending_self_task = Some(task);
                    emit.send(Event::SelfBusy(true));
                    emit.send(Event::Notice(
                        "AppVault's task is queued until current tasks finish".into(),
                        false,
                    ));
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                busy.insert(crate::self_manage::ID.into(), cancel.clone());
                emit.send(Event::SelfBusy(true));
                let tx = done_tx.clone();
                let c = config.clone();
                let http = client.clone();
                let e = emit.clone();
                if task == SelfTask::Update {
                    emit.send(Event::Progress(
                        crate::self_manage::ID.into(),
                        Progress {
                            phase: "Resolving AppVault release".into(),
                            ..Default::default()
                        },
                    ));
                }
                rt.spawn(async move {
                    let result = async {
                        match task {
                            SelfTask::Refresh => {
                                tokio::task::spawn_blocking(crate::self_manage::status).await?
                            }
                            SelfTask::Install => {
                                tokio::task::spawn_blocking(move || crate::self_manage::install(&c))
                                    .await?
                            }
                            SelfTask::Rollback => {
                                tokio::task::spawn_blocking(move || {
                                    crate::self_manage::rollback(&c)
                                })
                                .await?
                            }
                            SelfTask::Check => crate::self_manage::check(&http, c.prerelease).await,
                            SelfTask::Update => {
                                crate::self_manage::update(&http, &c, cancel, move |p| {
                                    e.send(Event::Progress(crate::self_manage::ID.into(), p))
                                })
                                .await
                            }
                        }
                    }
                    .await;
                    let _ = tx.send(Done::SelfAction(task, result.map(Box::new)));
                });
            }
            Command::Shutdown => break,
            Command::Scan(force) => {
                pending_scan = true;
                force_scan |= force;
            }
            Command::Check(id) => {
                for app in db
                    .apps
                    .iter_mut()
                    .filter(|a| id.as_ref().is_none_or(|id| id == &a.id))
                {
                    if busy.contains_key(&app.id) || !checking.insert(app.id.clone()) {
                        continue;
                    }
                    let mut app = app.clone();
                    let tx = done_tx.clone();
                    let c = client.clone();
                    let limit = check_limit.clone();
                    let pre = config.prerelease;
                    rt.spawn(async move {
                        let _permit = limit.acquire().await;
                        crate::providers::check(&c, &mut app, pre).await;
                        let _ = tx.send(Done::Check(Box::new(app)));
                    });
                }
                for app in &mut db.apps {
                    if checking.contains(&app.id) {
                        app.update_state = UpdateState::Checking;
                    }
                }
                dirty = true;
            }
            Command::UpdateAll => {
                for app in &db.apps {
                    if app.update_state == UpdateState::Available {
                        let _ = self_tx.send(Command::Update(app.id.clone()));
                    }
                }
            }
            Command::Cancel(id) => {
                if id == crate::installer::ID && pending_github_install.take().is_some() {
                    emit.send(Event::Finished(id.clone()));
                    emit.send(Event::GithubResult(Err(GithubError {
                        message: "Installation cancelled".into(),
                        choices: vec![],
                    })));
                }
                if id == crate::self_manage::ID && pending_self_task.take().is_some() {
                    emit.send(Event::SelfBusy(false));
                }
                if let Some(cancel) = busy.get(&id) {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
            Command::SaveConfig(c) => {
                let restricted = c.directory != config.directory
                    || c.download_concurrency != config.download_concurrency;
                if restricted && (scanning || !busy.is_empty()) {
                    emit.send(Event::Notice("Wait for current tasks before changing the directory or download concurrency".into(), true));
                    emit.send(Event::Config(config.clone()));
                    continue;
                }
                let saved = c.validate().and_then(|_| {
                    if c.auto_discover {
                        std::fs::create_dir_all(&c.directory)?;
                    }
                    c.save()
                });
                match saved {
                    Ok(()) => {
                        if c.directory != config.directory {
                            db.apps.clear();
                            dirty = true;
                        }
                        let changed = c.directory != config.directory
                            || c.auto_discover != config.auto_discover
                            || c.auto_integrate != config.auto_integrate;
                        if c.download_concurrency != config.download_concurrency {
                            download_limit =
                                Arc::new(tokio::sync::Semaphore::new(c.download_concurrency));
                        }
                        config = c;
                        rewatch = true;
                        pending_scan |= changed && config.auto_discover;
                        emit.send(Event::Notice("Settings saved".into(), false));
                    }
                    Err(e) => emit.send(Event::Notice(format!("Settings not saved: {e:#}"), true)),
                }
                emit.send(Event::Config(config.clone()));
            }
            Command::SetSource(id, source) => {
                if busy.contains_key(&id) {
                    emit.send(Event::Notice(
                        "Cancel the current download before changing its source".into(),
                        true,
                    ));
                    continue;
                }
                if let Some(app) = db.apps.iter_mut().find(|a| a.id == id) {
                    if let Some(s) = &source
                        && let Err(e) = crate::providers::https(&s.url)
                    {
                        emit.send(Event::Notice(e.to_string(), true));
                        continue;
                    }
                    if app.source != source {
                        app.asset_hint = None;
                    }
                    app.source = source;
                    app.asset_choices.clear();
                    app.release = None;
                    app.checked_at = None;
                    app.retry_after = None;
                    app.retry_host = None;
                    app.error = None;
                    app.update_state = if app.source.is_none() {
                        UpdateState::NotConfigured
                    } else if app.source.as_ref().is_some_and(|s| s.verified) {
                        pending_checks.insert(id.clone());
                        UpdateState::Checking
                    } else {
                        UpdateState::NeedsConfirmation
                    };
                    dirty = true;
                }
            }
            Command::OpenFolder(path) => {
                let e = emit.clone();
                rt.spawn_blocking(move || {
                    if let Err(err) = crate::launcher::open_path(&path) {
                        e.send(Event::Notice(err.to_string(), true));
                    }
                });
            }
            Command::OpenUrl(url) => {
                let e = emit.clone();
                rt.spawn_blocking(move || {
                    if let Err(err) = crate::launcher::open_url(&url) {
                        e.send(Event::Notice(err.to_string(), true));
                    }
                });
            }
            Command::OpenLocation(id) => {
                if let Some(app) = db.apps.iter().find(|a| a.id == id) {
                    let path = app.path.clone();
                    let e = emit.clone();
                    rt.spawn_blocking(move || {
                        if let Err(err) = crate::launcher::open_location(&path) {
                            e.send(Event::Notice(err.to_string(), true));
                        }
                    });
                }
            }
            Command::LoadIcon(id, path) => {
                let e = emit.clone();
                rt.spawn_blocking(move || {
                    if let Ok(img) = image::open(&path) {
                        let img = img.thumbnail(192, 192).to_rgba8();
                        let size = [img.width() as usize, img.height() as usize];
                        e.send(Event::Icon(id, img.into_raw(), size));
                    }
                });
            }
            Command::ClearCache => {
                if scanning || !busy.is_empty() || catalog_loading || !catalog_icons.is_empty() {
                    emit.send(Event::Notice(
                        "Wait for current tasks before clearing the cache".into(),
                        true,
                    ));
                    continue;
                }
                let dir = crate::config::cache_dir();
                match std::fs::remove_dir_all(&dir) {
                    Ok(()) => {
                        pending_scan = true;
                        force_scan = true;
                        emit.send(Event::Notice(
                            "Metadata and icon cache cleared".into(),
                            false,
                        ));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => emit.send(Event::Notice(e.to_string(), true)),
                }
            }
            action => {
                if busy.contains_key(crate::self_manage::ID)
                    || busy.contains_key(crate::installer::ID)
                {
                    emit.send(Event::Notice(
                        "Wait for the current installation before changing application files"
                            .into(),
                        true,
                    ));
                    continue;
                }
                let id = match &action {
                    Command::Update(id)
                    | Command::Download(id, _)
                    | Command::Integrate(id)
                    | Command::Launch(id, _)
                    | Command::Rollback(id)
                    | Command::Remove(id, _) => id.clone(),
                    _ => continue,
                };
                if scanning {
                    emit.send(Event::Notice(
                        "Wait for the scan to finish before changing application files".into(),
                        true,
                    ));
                    continue;
                }
                let Some(app) = db.apps.iter().find(|a| a.id == id).cloned() else {
                    continue;
                };
                if busy.contains_key(&id) {
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                busy.insert(id.clone(), cancel.clone());
                let c = config.clone();
                let tx = done_tx.clone();
                let e = emit.clone();
                if matches!(action, Command::Update(_) | Command::Download(..)) {
                    let manual = matches!(action, Command::Download(..));
                    if let Command::Download(_, expected) = &action
                        && (app.source.as_ref() != Some(expected) || !expected.verified)
                    {
                        busy.remove(&id);
                        emit.send(Event::Notice(
                            "The source changed or is unconfirmed. Review it before downloading."
                                .into(),
                            true,
                        ));
                        continue;
                    }
                    let cached_release = app.release.clone();
                    if !manual && cached_release.is_none() {
                        busy.remove(&id);
                        emit.send(Event::Notice("Check for updates first".into(), true));
                        continue;
                    }
                    if !manual && app.update_state != UpdateState::Available {
                        busy.remove(&id);
                        continue;
                    }
                    let http = client.clone();
                    let limit = download_limit.clone();
                    e.send(Event::Progress(
                        id.clone(),
                        Progress {
                            phase: "Queued".into(),
                            ..Default::default()
                        },
                    ));
                    rt.spawn(async move {
                        let permit=tokio::select! {_=async {while !cancel.load(Ordering::Relaxed) {tokio::time::sleep(Duration::from_millis(100)).await;}}=>None,p=limit.acquire()=>p.ok()};
                        let mut installed_release = None;
                        let result = async {
                            anyhow::ensure!(permit.is_some(), "Download cancelled");
                            let release = if manual {
                                crate::providers::ensure_retry_allowed(&app)?;
                                tokio::select! {
                                    r=crate::providers::resolve_for_app(&http,&app,c.prerelease) => r?,
                                    _=async {while !cancel.load(Ordering::Relaxed) {tokio::time::sleep(Duration::from_millis(100)).await;}} => anyhow::bail!("Download cancelled"),
                                }
                            } else {cached_release.context("Check for updates first")?};
                            let progress_id=id.clone();
                            let backup=crate::updater::update(&http,&app,&release,&c,cancel,move |p|e.send(Event::Progress(progress_id.clone(),p))).await?;
                            installed_release=Some(Box::new(release));
                            Ok(format!("{} updated. Backup: {}",app.metadata.name,backup.display()))
                        }.await;
                        let _=tx.send(Done::Action(id,result,true,installed_release));
                    });
                } else {
                    rt.spawn_blocking(move || {
                        let rescan = !matches!(action, Command::Launch(..));
                        let result = match action {
                            Command::Integrate(_) => crate::desktop::integrate(&app)
                                .map(|p| format!("Desktop entry: {}", p.display())),
                            Command::Launch(_, executable) => {
                                crate::launcher::launch(&app.path, executable)
                                    .map(|_| format!("Launched {}", app.metadata.name))
                            }
                            Command::Rollback(_) => crate::updater::rollback(&app, &c)
                                .map(|_| format!("Restored previous {}", app.metadata.name)),
                            Command::Remove(_, entries) => crate::updater::remove(&app, &entries)
                                .map(|report| {
                                    let mut message = format!(
                                        "Removed {} and {} desktop entries",
                                        app.metadata.name, report.removed_entries
                                    );
                                    if report.retained_entries > 0 {
                                        message.push_str(&format!(
                                            ". Kept {} unselected desktop entries",
                                            report.retained_entries
                                        ));
                                    }
                                    message
                                }),
                            _ => unreachable!(),
                        };
                        let _ = tx.send(Done::Action(id, result, rescan, None));
                    });
                }
            }
        }
    }
    watch_stop.store(true, Ordering::Relaxed);
    for cancel in busy.values() {
        cancel.store(true, Ordering::Relaxed);
    }
    // Let atomic file commits finish before releasing the single-instance lock.
    rt.shutdown_timeout(Duration::from_secs(30));
}
