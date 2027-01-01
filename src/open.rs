//! Explicit local file activation. Discovery and inspection never enter this path.
use crate::{config, installer, launcher, scanner, storage, updater};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

fn regular_file(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Select a regular AppImage file"));
    }
    Ok(file)
}

fn identical(mut a: &File, mut b: &File) -> io::Result<bool> {
    let mut left = [0; 65536];
    let mut right = [0; 65536];
    loop {
        let n = a.read(&mut left)?;
        if n == 0 {
            return Ok(b.read(&mut right[..1])? == 0);
        }
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
    }
}

fn validate(path: &Path) -> Result<()> {
    std::panic::catch_unwind(|| updater::validate_image(path, installer::architecture()?))
        .map_err(|_| anyhow::anyhow!("Malformed AppImage filesystem"))?
}

fn prepare(source: &File, dest: &Path) -> Result<fs::Metadata> {
    let original = source.metadata()?;
    ensure!(
        original.len() <= updater::MAX_IMAGE_SIZE,
        "AppImage exceeds 16 GiB safety limit"
    );
    match regular_file(dest) {
        Ok(file) => {
            let stat = file.metadata()?;
            ensure!(stat.nlink() == 1, "Refusing a multiply linked destination");
            ensure!(
                (original.dev(), original.ino()) == (stat.dev(), stat.ino())
                    || (original.len() == stat.len() && identical(source, &file)?),
                "{} already exists with different contents. Rename the download or update the installed app in AppVault.",
                dest.display()
            );
            validate(dest)?;
            if stat.mode() & 0o100 == 0 {
                file.set_permissions(fs::Permissions::from_mode((stat.mode() & 0o777) | 0o100))?;
            }
            Ok(stat)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let dir = dest.parent().context("Missing Applications directory")?;
            let mut staged = tempfile::NamedTempFile::new_in(dir)?;
            let copied = io::copy(&mut source.take(original.len()), staged.as_file_mut())?;
            ensure!(
                copied == original.len()
                    && source.metadata()?.modified()? == original.modified()?,
                "Download changed while copying. Wait for it to finish."
            );
            validate(staged.path())?;
            staged
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o700))?;
            staged.as_file().sync_all()?;
            let stat = staged.as_file().metadata()?;
            staged.persist_noclobber(dest)?;
            File::open(dir)?.sync_all()?;
            Ok(stat)
        }
        Err(e) => Err(e.into()),
    }
}

pub fn integrate_and_run(path: &Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| installer::safe_filename(s))
        .context("Select a local .AppImage file")?;
    let source = regular_file(path).context("Cannot open the selected AppImage")?;
    let config = config::Config::load()?;
    let dest = config.directory.join(name);
    crate::desktop::quoted_exec(&dest)?;
    if let Some(own) = crate::self_manage::installed_path() {
        ensure!(
            fs::canonicalize(path)? != own && dest != own,
            "Open AppVault itself from the application menu"
        );
    }
    fs::create_dir_all(&config.directory)?;
    let dir = config::state_dir();
    fs::create_dir_all(&dir)?;
    // Serialize simultaneous file-manager launches, not the running GUI.
    let imports = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("open.lock"))?;
    fs2::FileExt::lock_exclusive(&imports)?;
    // A running window owns library.json and observes the atomic rename via its watcher.
    let instance = match storage::instance_lock() {
        Ok(lock) => Some(lock),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => None,
        Err(e) => return Err(e.into()),
    };
    let library = dir.join("library.json");
    let mut db = storage::Database::load(&library)?;
    let cached = db
        .apps
        .iter()
        .find(|app| app.path == dest && dest.is_file());
    let id = cached
        .map(|a| a.id.clone())
        .unwrap_or_else(|| storage::id_for_path(&dest));
    let _lock = updater::AppLock::acquire(&id)?;
    let stat = prepare(&source, &dest)?;
    let mut scan = scanner::scan_paths(
        [dest.clone()],
        cached.map(std::slice::from_ref).unwrap_or_default(),
        &config::cache_dir().join("icons"),
        false,
        true,
    )?;
    ensure!(scan.warnings.is_empty(), "{}", scan.warnings.join("\n"));
    let app = scan.apps.pop().context("Cannot import this AppImage")?;
    ensure!(
        app.device == stat.dev()
            && app.inode == stat.ino()
            && app.size == stat.len()
            && app.modified_ns == updater::modified_ns(&stat),
        "AppImage changed during integration"
    );
    let installed = if instance.is_some() {
        db.apps.retain(|old| old.path != dest);
        db.apps.push(app);
        db.save(&library)?;
        db.apps.last().unwrap()
    } else {
        &app
    };
    updater::assert_current(installed)?;
    launcher::launch(&dest, false)
}
