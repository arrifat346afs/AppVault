use crate::model::AppRecord;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::Path};

/// Only the instance holding this lock may replace library.json.
pub(crate) fn instance_lock() -> std::io::Result<fs::File> {
    let dir = crate::config::state_dir();
    fs::create_dir_all(&dir)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("instance.lock"))?;
    fs2::FileExt::try_lock_exclusive(&file)?;
    Ok(file)
}

#[derive(Default, Serialize, Deserialize)]
pub struct Database {
    pub schema: u32,
    pub apps: Vec<AppRecord>,
}
impl Database {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self {
                schema: 1,
                apps: vec![],
            });
        }
        let mut db: Self = serde_json::from_slice(&fs::read(path)?)
            .context("Cannot read application database; original file retained")?;
        anyhow::ensure!(
            db.schema == 1,
            "Unsupported application database schema {}",
            db.schema
        );
        for app in &mut db.apps {
            if app.update_state == crate::model::UpdateState::Checking {
                app.update_state = crate::model::UpdateState::Failed;
                app.error =
                    Some("The previous check was interrupted. Check for updates again.".into());
            }
        }
        Ok(db)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        atomic_json(path, self)
    }
}
pub fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("Missing parent directory")?;
    fs::create_dir_all(parent)?;
    let mut f = tempfile::NamedTempFile::new_in(parent)?;
    f.write_all(&serde_json::to_vec_pretty(value)?)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
pub fn id_for_path(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    use std::os::unix::ffi::OsStrExt;
    hex::encode(&Sha256::digest(path.as_os_str().as_bytes())[..12])
}
