use crate::{config, model::AppRecord};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    io::Read,
    path::{Path, PathBuf},
};

pub fn parse_entry(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let mut active = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            active = line == "[Desktop Entry]";
            continue;
        }
        if !active || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            fields
                .entry(key.trim().to_owned())
                .or_insert_with(|| value.trim().to_owned());
        }
    }
    fields
}
fn unescape(value: &str) -> String {
    let mut chars = value.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(c) => {
                    out.push('\\');
                    out.push(c);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}
/// Desktop Exec tokenization is deliberately not shell evaluation.
pub fn exec_tokens(value: &str) -> Option<Vec<String>> {
    let value = unescape(value);
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut escape = false;
    let mut started = false;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if escape {
            word.push(c);
            escape = false;
            continue;
        }
        match c {
            '\\' => {
                escape = true;
                started = true;
            }
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    out.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            '%' => match chars.next() {
                Some('%') => word.push('%'),
                Some(
                    'f' | 'F' | 'u' | 'U' | 'i' | 'c' | 'k' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm',
                ) => {}
                _ => return None,
            },
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if quoted || escape {
        return None;
    }
    if started {
        out.push(word);
    }
    Some(out)
}

fn executable_token(tokens: &[String], depth: usize) -> Option<String> {
    if depth > 4 || tokens.is_empty() {
        return None;
    }
    let base = Path::new(&tokens[0]).file_name()?.to_str()?;
    match base {
        "env" => {
            let mut i = 1;
            while i < tokens.len() {
                let t = &tokens[i];
                if t == "--" {
                    i += 1;
                    break;
                }
                if t == "-u" || t == "--unset" {
                    i += 2;
                    continue;
                }
                if t == "-i" || t == "--ignore-environment" || t.contains('=') {
                    i += 1;
                    continue;
                }
                if t.starts_with('-') {
                    return None;
                }
                break;
            }
            executable_token(tokens.get(i..)?, depth + 1)
        }
        "nohup" | "setsid" | "exec" => executable_token(tokens.get(1..)?, depth + 1),
        "nice" => {
            let i = if tokens.get(1).is_some_and(|s| s == "-n") {
                3
            } else {
                1
            };
            executable_token(tokens.get(i..)?, depth + 1)
        }
        // Arbitrary shell expressions and wrapper scripts cannot be reliably resolved.
        "sh" | "bash" | "dash" | "zsh" => None,
        _ => Some(tokens[0].clone()),
    }
}

fn resolved_paths(text: &str) -> Vec<PathBuf> {
    let fields = parse_entry(text);
    let mut paths = Vec::new();
    if let Some(value) = fields.get("TryExec") {
        paths.push(unescape(value));
    }
    for key in ["Exec", "TryExec"] {
        if let Some(path) = fields
            .get(key)
            .and_then(|s| exec_tokens(s))
            .and_then(|t| executable_token(&t, 0))
        {
            paths.push(path);
        }
    }
    paths
        .into_iter()
        .filter_map(|value| {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                fs::canonicalize(path).ok()
            } else if path.components().count() == 1 {
                env::split_paths(&env::var_os("PATH")?)
                    .map(|p| p.join(&path))
                    .find_map(|p| fs::canonicalize(p).ok())
            } else {
                None
            }
        })
        .collect()
}
pub fn references(text: &str, image: &Path) -> bool {
    fs::canonicalize(image).is_ok_and(|target| resolved_paths(text).contains(&target))
}
pub fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![config::data_home().join("applications")];
    let xdg = env::var_os("XDG_DATA_DIRS")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(
        env::split_paths(&xdg)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("applications")),
    );
    // Include the standard locations even when custom XDG directories are present.
    dirs.extend([
        config::home().join(".local/share/applications"),
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
    ]);
    dirs.sort();
    dirs.dedup();
    dirs
}

pub type DesktopIndex = BTreeMap<PathBuf, Vec<PathBuf>>;
pub fn index_in(dirs: &[PathBuf]) -> DesktopIndex {
    let mut out = DesktopIndex::new();
    let mut visited = 0usize;
    let mut pending: Vec<_> = dirs.iter().map(|p| (p.clone(), 0)).collect();
    while let Some((dir, depth)) = pending.pop() {
        if depth > 8 || visited >= 50_000 {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(ft) = e.file_type() else {
                continue;
            };
            if ft.is_dir() {
                pending.push((e.path(), depth + 1));
            } else if e.path().extension().is_some_and(|s| s == "desktop")
                && let Ok(f) = fs::File::open(e.path())
            {
                let mut text = String::new();
                if f.take(256 * 1024).read_to_string(&mut text).is_ok() {
                    visited += 1;
                    for target in resolved_paths(&text) {
                        let entries = out.entry(target).or_default();
                        if !entries.contains(&e.path()) {
                            entries.push(e.path());
                        }
                    }
                }
            }
        }
    }
    out
}
pub fn find(index: &DesktopIndex, image: &Path) -> Vec<PathBuf> {
    fs::canonicalize(image)
        .ok()
        .and_then(|p| index.get(&p).cloned())
        .unwrap_or_default()
}

fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(4096)
        .collect::<String>()
        .replace('\\', "\\\\")
}
pub fn quoted_exec(path: &Path) -> Result<String> {
    let path = path
        .to_str()
        .context("Desktop integration requires a UTF-8 path")?;
    ensure!(
        !path.chars().any(char::is_control),
        "Control characters in executable path"
    );
    let mut token = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '\\' | '$' | '`' => {
                token.push('\\');
                token.push(c);
            }
            '%' => token.push_str("%%"),
            _ => token.push(c),
        }
    }
    token.push('"');
    Ok(token.replace('\\', "\\\\"))
}

fn ownership_path() -> PathBuf {
    config::state_dir().join("integrations.json")
}
fn ownership() -> Result<HashMap<PathBuf, String>> {
    let p = ownership_path();
    if !p.exists() {
        return Ok(HashMap::new());
    }
    Ok(serde_json::from_slice(&fs::read(p)?)?)
}
fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}
pub fn is_owned(path: &Path) -> bool {
    ownership()
        .ok()
        .and_then(|map| map.get(path).cloned())
        .zip(fs::read(path).ok())
        .is_some_and(|(hash, b)| hash == digest(&b))
}
pub fn integrate(app: &AppRecord) -> Result<PathBuf> {
    let index = index_in(&application_dirs());
    if let Some(p) = find(&index, &app.path).first() {
        return Ok(p.clone());
    }
    let dir = config::data_home().join("applications");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("appvault-{}.desktop", app.id));
    ensure!(
        !path.exists(),
        "Desktop entry already exists; refusing to overwrite it"
    );
    let mut text = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nTryExec={}\nTerminal=false\nX-AppVault-Id={}\n",
        clean(&app.metadata.name),
        quoted_exec(&app.path)?,
        clean(app.path.to_str().context("Non-UTF-8 path")?),
        app.id
    );
    if let Some(c) = &app.metadata.description {
        text.push_str(&format!("Comment={}\n", clean(c)));
    }
    for (key, values) in [
        ("Categories", &app.metadata.categories),
        ("MimeType", &app.metadata.mime_types),
    ] {
        let values: Vec<_> = values
            .iter()
            .filter(|s| {
                s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-+./_".contains(c))
            })
            .cloned()
            .collect();
        if !values.is_empty() {
            text.push_str(&format!("{key}={};\n", values.join(";")));
        }
    }
    if let Some(icon) = &app.metadata.icon {
        let dest = config::data_home().join(format!(
            "icons/hicolor/192x192/apps/appvault-{}.png",
            app.id
        ));
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(icon, &dest)?;
        text.push_str(&format!(
            "Icon={}\n",
            clean(dest.to_str().context("Invalid icon path")?)
        ));
    }
    let mut owners = ownership()?;
    // create_new protects desktop entries installed concurrently by another manager.
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    owners.insert(path.clone(), digest(text.as_bytes()));
    crate::storage::atomic_json(&ownership_path(), &owners)?;
    refresh(&dir);
    Ok(path)
}
pub fn remove_owned(path: &Path) -> Result<()> {
    ensure!(
        is_owned(path),
        "Entry was not created by AppVault or was changed externally; it was retained"
    );
    delete_entry(path)
}
/// Called only for an entry explicitly selected in the removal confirmation.
/// Recheck its target while the AppImage still exists; never match by display name.
pub fn remove_confirmed(path: &Path, image: &Path) -> Result<()> {
    let mut text = String::new();
    fs::File::open(path)?
        .take(256 * 1024)
        .read_to_string(&mut text)?;
    ensure!(
        references(&text, image),
        "Desktop entry {} no longer points to this AppImage; it was retained",
        path.display()
    );
    delete_entry(path)
}
fn delete_entry(path: &Path) -> Result<()> {
    let mut owners = ownership()?;
    fs::remove_file(path)
        .with_context(|| format!("Cannot remove desktop entry {}", path.display()))?;
    owners.remove(path);
    crate::storage::atomic_json(&ownership_path(), &owners)?;
    if let Some(dir) = path.parent() {
        refresh(dir);
    }
    Ok(())
}
fn refresh(dir: &Path) {
    let _ = std::process::Command::new("update-desktop-database")
        .arg(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}
