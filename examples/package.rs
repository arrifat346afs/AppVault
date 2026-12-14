//! Assemble a Type 2 AppImage using the upstream runtime and backhand writer.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};
fn main() -> Result<()> {
    let a: Vec<_> = std::env::args_os().skip(1).collect();
    ensure!(
        a.len() == 3,
        "Usage: cargo run --release --example package -- RUNTIME APPDIR OUTPUT"
    );
    let runtime = fs::read(&a[0])?;
    ensure!(
        runtime.starts_with(b"\x7fELF") && &runtime[8..11] == b"AI\x02",
        "Invalid AppImage runtime"
    );
    // Type 2 runtimes find the payload at the ELF boundary. Do not insert padding.
    let shoff = u64::from_le_bytes(runtime[40..48].try_into()?);
    let count = u16::from_le_bytes(runtime[60..62].try_into()?) as u64;
    let size = u16::from_le_bytes(runtime[58..60].try_into()?) as u64;
    ensure!(
        shoff + count * size == runtime.len() as u64,
        "Runtime must end at its section header table"
    );
    let root = Path::new(&a[1]);
    // Publish standard icon-theme sizes as well as the original AppImage icon.
    // This runs only during packaging, keeping image tools out of runtime requirements.
    let icon = image::open(root.join("io.appvault.AppVault.png"))?;
    for size in [16, 24, 32, 48, 64, 96, 128, 192, 256, 512] {
        let dir = root.join(format!("usr/share/icons/hicolor/{size}x{size}/apps"));
        fs::create_dir_all(&dir)?;
        icon.resize_exact(size, size, image::imageops::FilterType::Lanczos3)
            .save(dir.join("io.appvault.AppVault.png"))?;
    }
    let mut writer = backhand::FilesystemWriter::default();
    // The pinned modern runtime supports zlib and Zstd, but not XZ.
    writer.set_compressor(backhand::FilesystemCompressor::new(
        backhand::compression::Compressor::Zstd,
        None,
    )?);
    fn walk(
        dir: &Path,
        root: &Path,
        writer: &mut backhand::FilesystemWriter<'_, '_, '_>,
    ) -> Result<()> {
        let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<_>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            let m = fs::symlink_metadata(&p)?;
            let relative = p.strip_prefix(root)?;
            let header = backhand::NodeHeader {
                permissions: (m.mode() & 0o777) as u16,
                uid: 0,
                gid: 0,
                mtime: 0,
            };
            if m.is_dir() {
                writer.push_dir(relative, header)?;
                walk(&p, root, writer)?;
            } else if m.is_file() {
                writer.push_file_from_path(&p, relative, header)?;
            } else if m.file_type().is_symlink() {
                writer.push_symlink(fs::read_link(&p)?, relative, header)?;
            }
        }
        Ok(())
    }
    walk(root, root, &mut writer)?;
    let parent = Path::new(&a[2]).parent().context("No output directory")?;
    fs::create_dir_all(parent)?;
    let mut payload = tempfile::tempfile()?;
    writer.write(&mut payload)?;
    use std::io::{Seek, SeekFrom};
    payload.seek(SeekFrom::Start(0))?;
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    output.write_all(&runtime)?;
    let mut buf = [0u8; 65536];
    loop {
        let n = payload.read(&mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
    }
    output
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    output.as_file().sync_all()?;
    appvault::appimage::validate(output.path())?;
    output.persist(Path::new(&a[2]))?;
    println!("{}", Path::new(&a[2]).display());
    Ok(())
}
