mod common;

use appvault::{appimage, desktop, storage::Database};
use std::{
    fs,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::UnixDatagram,
    },
    path::Path,
    process::Command,
    time::Duration,
};

// This local test runtime reports the actual executable selected by the handler.
// It does not mount or execute anything in the attached SquashFS fixture.
fn runnable_image(root: &Path, path: &Path) {
    let src = root.join("runtime.c");
    fs::write(
        &src,
        r#"
#include <sys/socket.h>
#include <sys/un.h>
#include <string.h>
#include <stdlib.h>
int main(int argc, char **argv) {
    int fd = socket(AF_UNIX, SOCK_DGRAM, 0);
    struct sockaddr_un addr = { .sun_family = AF_UNIX };
    const char *name = getenv("APPVAULT_TEST_REPORT");
    if (!name || strlen(name) >= sizeof(addr.sun_path) || argc != 1) return 1;
    strcpy(addr.sun_path, name);
    return sendto(fd, argv[0], strlen(argv[0]), 0, (void *)&addr, sizeof(addr)) < 0;
}
"#,
    )
    .unwrap();
    let runtime = root.join("runtime");
    assert!(
        Command::new("cc")
            .arg(src)
            .arg("-o")
            .arg(&runtime)
            .status()
            .unwrap()
            .success()
    );
    let mut elf = fs::read(runtime).unwrap();
    elf[8..11].copy_from_slice(b"AI\x02");
    common::fixture(path, Some("1.0"), 62);
    let offset = appimage::validate(path).unwrap().offset as usize;
    elf.extend_from_slice(&fs::read(path).unwrap()[offset..]);
    fs::write(path, elf).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn file_manager_imports_once_and_runs_only_the_selected_image() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let download = root.join("Example $100% (1).aPpImAgE");
    runnable_image(root, &download);
    let original = fs::read(&download).unwrap();
    let report = root.join("report");
    let socket = UnixDatagram::bind(&report).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let data = root.join("data");
    let config = root.join("config/appvault/config.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let dir = root.join("Managed Apps");
    fs::write(
        &config,
        serde_json::json!({"directory":dir,"auto_integrate":false,"auto_discover":false})
            .to_string(),
    )
    .unwrap();
    let dest = dir.join(download.file_name().unwrap());
    let run = |path: &Path| {
        Command::new(env!("CARGO_BIN_EXE_appvault"))
            .env("HOME", root)
            .env("XDG_DATA_HOME", &data)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("APPVAULT_TEST_REPORT", &report)
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .arg(path)
            .output()
            .unwrap()
    };
    let opened = |path: &Path| {
        let out = run(path);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut buf = [0; 4096];
        let len = socket.recv(&mut buf).unwrap();
        assert_eq!(&buf[..len], dest.as_os_str().as_encoded_bytes());
    };
    opened(&download);
    let inode = fs::metadata(&dest).unwrap().ino();
    opened(&download);
    assert_eq!(fs::metadata(&download).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::read(&download).unwrap(), original);
    let db_path = data.join("appvault/library.json");
    let db = Database::load(&db_path).unwrap();
    assert_eq!(db.apps.len(), 1);
    let app = &db.apps[0];
    assert_eq!(app.path, dest);
    assert_eq!(app.desktop_entries.len(), 1);
    let text = fs::read_to_string(&app.desktop_entries[0]).unwrap();
    assert!(desktop::references(&text, &dest));
    assert!(!text.contains("malicious"));
    assert!(app.metadata.icon.as_ref().unwrap().is_file());

    let owner = fs::File::open(data.join("appvault/instance.lock")).unwrap();
    fs2::FileExt::try_lock_exclusive(&owner).unwrap();
    let saved = fs::read(&db_path).unwrap();
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o600)).unwrap();
    opened(&dest);
    assert_eq!(fs::read(&db_path).unwrap(), saved);
    assert_eq!(fs::metadata(&dest).unwrap().ino(), inode);
    let mut different = original.clone();
    different[12] ^= 1;
    fs::write(&download, different).unwrap();
    assert!(!run(&download).status.success());
    assert_eq!(fs::read(&dest).unwrap(), original);
    let invalid = root.join("Invalid.AppImage");
    fs::write(&invalid, b"not an executable").unwrap();
    assert!(!run(&invalid).status.success());
    assert!(!dir.join("Invalid.AppImage").exists());
    let linked = root.join("Link.AppImage");
    std::os::unix::fs::symlink(&dest, &linked).unwrap();
    assert!(!run(&linked).status.success());
    assert!(!dir.join("Link.AppImage").exists());
}
