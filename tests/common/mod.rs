#![allow(dead_code)]
use backhand::{FilesystemWriter, NodeHeader};
use std::{
    fs,
    io::{Cursor, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};
pub fn fixture(path: &Path, version: Option<&str>, arch: u16) {
    fixture_named(path, version, arch, "Fixture App");
}
pub fn fixture_named(path: &Path, version: Option<&str>, arch: u16, name: &str) {
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nComment=A real filesystem fixture\nIcon=fixture\nCategories=Utility;\nMimeType=text/plain;\n{}Exec=malicious --ignored\n",
        version
            .map(|v| format!("X-AppImage-Version={v}\n"))
            .unwrap_or_default()
    );
    let mut fs = FilesystemWriter::default();
    fs.push_file(
        Cursor::new(desktop.into_bytes()),
        "fixture.desktop",
        NodeHeader::default(),
    )
    .unwrap();
    fs.push_file(Cursor::new(br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#40b891"/></svg>"##),"fixture.svg",NodeHeader::default()).unwrap();
    fs.push_file(Cursor::new(format!(r#"<component type="desktop-application"><name>{name}</name><summary>Fixture summary</summary><developer_name>Test Developer</developer_name><project_license>MIT</project_license><url type="homepage">https://example.org</url><url type="vcs-browser">https://github.com/example/fixture</url><releases><release version="99.0"/></releases></component>"#).into_bytes()),"fixture.metainfo.xml",NodeHeader::default()).unwrap();
    let mut payload = Cursor::new(vec![]);
    fs.write(&mut payload).unwrap();
    let mut elf = vec![0u8; 352];
    elf[..4].copy_from_slice(b"\x7fELF");
    elf[4] = 2;
    elf[5] = 1;
    elf[6] = 1;
    elf[8..11].copy_from_slice(b"AI\x02");
    elf[16..18].copy_from_slice(&2u16.to_le_bytes());
    elf[18..20].copy_from_slice(&arch.to_le_bytes());
    elf[20..24].copy_from_slice(&1u32.to_le_bytes());
    elf[40..48].copy_from_slice(&160u64.to_le_bytes());
    elf[52..54].copy_from_slice(&64u16.to_le_bytes());
    elf[58..60].copy_from_slice(&64u16.to_le_bytes());
    elf[60..62].copy_from_slice(&3u16.to_le_bytes());
    elf[62..64].copy_from_slice(&1u16.to_le_bytes());
    let names = b"\0.shstrtab\0.upd_info\0";
    elf[64..64 + names.len()].copy_from_slice(names);
    let update = b"zsync|https://example.org/Fixture-x86_64.AppImage.zsync";
    elf[96..96 + update.len()].copy_from_slice(update);
    // Section 1: shstrtab; section 2: update information.
    elf[224..228].copy_from_slice(&1u32.to_le_bytes());
    elf[228..232].copy_from_slice(&3u32.to_le_bytes());
    elf[248..256].copy_from_slice(&64u64.to_le_bytes());
    elf[256..264].copy_from_slice(&(names.len() as u64).to_le_bytes());
    elf[288..292].copy_from_slice(&11u32.to_le_bytes());
    elf[292..296].copy_from_slice(&1u32.to_le_bytes());
    elf[312..320].copy_from_slice(&96u64.to_le_bytes());
    elf[320..328].copy_from_slice(&(update.len() as u64).to_le_bytes());
    let mut out = fs::File::create(path).unwrap();
    out.write_all(&elf).unwrap();
    out.write_all(payload.get_ref()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o751)).unwrap();
}
pub fn record(path: &Path) -> appvault::model::AppRecord {
    let m = fs::metadata(path).unwrap();
    appvault::model::AppRecord {
        id: appvault::storage::id_for_path(path),
        path: path.into(),
        size: m.len(),
        modified_ns: appvault::updater::modified_ns(&m),
        inode: m.ino(),
        device: m.dev(),
        metadata: appvault::metadata::inspect(
            path,
            &path.parent().unwrap().join("icons"),
            "fixture",
        )
        .unwrap(),
        ..Default::default()
    }
}
pub fn source() -> appvault::model::UpdateSource {
    appvault::model::UpdateSource {
        kind: appvault::model::SourceKind::Direct,
        url: "https://example.org/test.AppImage".into(),
        verified: true,
        asset_pattern: String::new(),
        version: Some("2.0".into()),
        checksum: None,
        release_tag: None,
        signing_fingerprint: None,
    }
}
pub fn tls_server(status: &str, body: Vec<u8>, declared: Option<usize>) -> String {
    tls_headers_server(status, body, declared, "")
}
pub fn tls_headers_server(
    status: &str,
    body: Vec<u8>,
    declared: Option<usize>,
    headers: &str,
) -> String {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
    let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert.cert.der().clone()], key.into())
    .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let status = status.to_owned();
    let headers = headers.to_owned();
    std::thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let conn = rustls::ServerConnection::new(std::sync::Arc::new(config)).unwrap();
        let mut stream = rustls::StreamOwned::new(conn, tcp);
        use std::io::Read;
        let mut req = [0; 8192];
        let _ = stream.read(&mut req);
        let head = format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
            declared.unwrap_or(body.len())
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&body);
        let _ = stream.flush();
    });
    format!("https://localhost:{port}/Fixture-x86_64.AppImage")
}
