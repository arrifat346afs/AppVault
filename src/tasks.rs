//! One coordinator owns state. Slow work runs on bounded background workers.
use crate::{
    config::Config,
    model::{AppRecord, UpdateSource, UpdateState},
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
    UpdateAll,
    Cancel(String),
    Integrate(String),
    Launch(String, bool),
    Rollback(String),
    Remove(String),
    SetSource(String, Option<UpdateSource>),
    SaveConfig(Config),
    ClearCache,
    OpenLocation(String),
    OpenUrl(String),
    OpenFolder(PathBuf),
    LoadIcon(String, PathBuf),
    Shutdown,
}
pub enum Event {
    Snapshot(Vec<AppRecord>),
    Scanning(bool),
    Config(Config),
    Notice(String, bool),
    Progress(String, Progress),
    Finished(String),
    Icon(String, Vec<u8>, [usize; 2]),
}
enum Done {
    Scan(Result<crate::scanner::ScanResult>),
    Check(Box<AppRecord>),
    Action(String, Result<String>, bool, Option<String>),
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
        let client = crate::providers::client()?;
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
    let mut known_versions: HashMap<String, String> = HashMap::new();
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
    emit.send(Event::Snapshot(db.apps.clone()));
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
        if pending_scan && !scanning && busy.is_empty() {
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
                Done::Scan(result) => {
                    scanning = false;
                    emit.send(Event::Scanning(false));
                    match result {
                        Ok(mut result) => {
                            for app in &mut result.apps {
                                if let Some(version) = known_versions.remove(&app.id)
                                    && app.metadata.version.is_none()
                                {
                                    app.metadata.version = Some(version);
                                }
                                if let Some(current) = db.apps.iter().find(|a| a.id == app.id) {
                                    app.source = current.source.clone();
                                    if current.modified_ns == app.modified_ns
                                        && current.inode == app.inode
                                        && current.size == app.size
                                    {
                                        app.update_state = current.update_state.clone();
                                        app.release = current.release.clone();
                                        app.checked_at = current.checked_at;
                                        app.error = current.error.clone();
                                        if app.metadata.version.is_none() {
                                            app.metadata.version = current.metadata.version.clone();
                                        }
                                    }
                                }
                            }
                            db.apps = result.apps;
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
                        current.update_state = app.update_state;
                        current.release = app.release;
                        current.error = app.error;
                        current.checked_at = app.checked_at;
                        if config.auto_install && current.update_state == UpdateState::Available {
                            pending_auto.insert(current.id.clone());
                        }
                        dirty = true;
                    }
                }
                Done::Action(id, result, rescan, version) => {
                    busy.remove(&id);
                    emit.send(Event::Finished(id.clone()));
                    match result {
                        Ok(message) => {
                            if let Some(v) = version {
                                known_versions.insert(id.clone(), v.clone());
                                if let Some(app) = db.apps.iter_mut().find(|a| a.id == id) {
                                    app.metadata.version = Some(v);
                                    app.release = None;
                                    app.update_state = UpdateState::UpToDate;
                                }
                            }
                            emit.send(Event::Notice(message, false));
                        }
                        Err(e) => emit.send(Event::Notice(format!("{e:#}"), true)),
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
            for app in &db.apps {
                if app.source.as_ref().is_some_and(|s| s.verified)
                    && app
                        .checked_at
                        .is_none_or(|t| crate::updater::now().saturating_sub(t) >= interval)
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
        let command = match rx.recv_timeout(Duration::from_millis(80)) {
            Ok(c) => c,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        match command {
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
                    app.source = source;
                    app.release = None;
                    app.checked_at = None;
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
                if scanning || !busy.is_empty() {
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
                let id = match &action {
                    Command::Update(id)
                    | Command::Integrate(id)
                    | Command::Launch(id, _)
                    | Command::Rollback(id)
                    | Command::Remove(id) => id.clone(),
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
                if matches!(action, Command::Update(_)) {
                    let Some(release) = app.release.clone() else {
                        busy.remove(&id);
                        emit.send(Event::Notice("Check for updates first".into(), true));
                        continue;
                    };
                    if app.update_state != UpdateState::Available {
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
                        let result=if permit.is_none() {Err(anyhow::anyhow!("Download cancelled"))} else {
                            let progress_id=id.clone();
                            crate::updater::update(&http,&app,&release,&c,cancel,move |p|e.send(Event::Progress(progress_id.clone(),p))).await.map(|p|format!("{} updated. Backup: {}",app.metadata.name,p.display()))
                        };
                        let version=result.as_ref().ok().map(|_|release.version);
                        let _=tx.send(Done::Action(id,result,true,version));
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
                            Command::Remove(_) => crate::updater::remove(&app)
                                .map(|_| format!("Removed {}", app.metadata.name)),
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
