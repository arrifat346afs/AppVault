use anyhow::{Context, Result, ensure};
use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

pub fn launch(path: &Path, make_executable: bool) -> Result<()> {
    crate::appimage::validate(path)?;
    let m = std::fs::metadata(path)?;
    if m.permissions().mode() & 0o111 == 0 {
        ensure!(
            make_executable,
            "File is not executable. Confirm ‘Make executable and launch’ first."
        );
        std::fs::set_permissions(
            path,
            std::fs::Permissions::from_mode(m.permissions().mode() | 0o100),
        )?;
    }
    let mut child = Command::new(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Cannot launch AppImage (the image may require FUSE)")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
pub fn open_location(path: &Path) -> Result<()> {
    open_path(path.parent().context("No parent directory")?)
}
pub fn open_path(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "Expected an absolute path");
    let mut child = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
pub fn open_url(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url)?;
    ensure!(
        matches!(parsed.scheme(), "https" | "http") && parsed.host_str().is_some(),
        "Unsupported website URL"
    );
    let mut child = Command::new("xdg-open")
        .arg(parsed.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
