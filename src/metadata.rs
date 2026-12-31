use crate::{appimage, model::Metadata};
use anyhow::{Context, Result, ensure};
use backhand::{FilesystemReader, InnerNode};
use std::{
    fs::{self, File},
    io::{BufReader, Read},
    path::{Component, Path},
};

pub fn inspect(path: &Path, icon_dir: &Path, id: &str) -> Result<Metadata> {
    let info = appimage::validate(path)?;
    let mut m = Metadata {
        name: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        name_from_filename: true,
        architecture: info.architecture,
        format: info.format,
        update_info: info.update_info,
        ..Default::default()
    };
    if info.format == 1 {
        m.warnings
            .push("Legacy Type 1: filesystem metadata extraction is unsupported".into());
        fill_filename_version(&mut m, path);
        return Ok(m);
    }
    let result = extract(path, info.offset, icon_dir, id, &mut m);
    if let Err(e) = result {
        m.warnings.push(format!("Metadata incomplete: {e:#}"));
    }
    fill_filename_version(&mut m, path);
    Ok(m)
}

const FILENAME_VERSION_WARNING: &str =
    "Installed version read from the AppImage filename; no embedded version was available.";
/// Embedded versions take precedence. A named version is a fallback, not an
/// inference from the latest upstream release or unrelated AppStream history.
pub fn fill_filename_version(metadata: &mut Metadata, path: &Path) {
    if metadata.version_from_filename
        || metadata
            .version
            .as_deref()
            .is_none_or(|v| v.trim().is_empty())
    {
        metadata.version = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(crate::versions::from_appimage_filename);
        metadata.version_from_filename = metadata.version.is_some();
        metadata.warnings.retain(|s| s != FILENAME_VERSION_WARNING);
        if metadata.version_from_filename {
            metadata.warnings.push(FILENAME_VERSION_WARNING.into());
        }
    }
}
pub fn set_release_version(metadata: &mut Metadata, version: String) {
    metadata.version = Some(version);
    metadata.version_from_filename = false;
    metadata.warnings.retain(|s| s != FILENAME_VERSION_WARNING);
}

fn extract(path: &Path, offset: u64, icon_dir: &Path, id: &str, m: &mut Metadata) -> Result<()> {
    let fs = FilesystemReader::from_reader_with_offset(BufReader::new(File::open(path)?), offset)?;
    let nodes: Vec<_> = fs.files().collect();
    ensure!(nodes.len() <= 200_000, "Too many filesystem entries");
    let read = |path: &Path, limit: u64| -> Result<Vec<u8>> {
        ensure!(
            !path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_))),
            "Unsafe embedded path"
        );
        let node = nodes
            .iter()
            .find(|n| n.fullpath == path)
            .context("Embedded file not found")?;
        let InnerNode::File(f) = &node.inner else {
            anyhow::bail!("Embedded resource is not a regular file");
        };
        ensure!(
            resource_len(&node.inner) as u64 <= limit,
            "Metadata resource exceeds limit"
        );
        let mut data = Vec::new();
        fs.file(f).reader().take(limit + 1).read_to_end(&mut data)?;
        ensure!(
            data.len() as u64 <= limit,
            "Metadata resource exceeds limit"
        );
        Ok(data)
    };
    let mut desktops: Vec<_> = nodes
        .iter()
        .filter(|n| n.fullpath.extension().is_some_and(|e| e == "desktop"))
        .collect();
    desktops.sort_by_key(|n| n.fullpath.components().count());
    let mut icon_name = None;
    if let Some(n) = desktops.first()
        && let Ok(data) = read(&n.fullpath, 256 * 1024)
    {
        let text = String::from_utf8_lossy(&data).into_owned();
        let fields = crate::desktop::parse_entry(&text);
        if let Some(v) = fields.get("Name").filter(|s| !s.trim().is_empty()) {
            m.name = v.clone();
            m.name_from_filename = false;
        }
        m.description = fields.get("Comment").cloned();
        m.version = fields
            .get("X-AppImage-Version")
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        m.categories = split_list(fields.get("Categories"));
        m.mime_types = split_list(fields.get("MimeType"));
        icon_name = fields.get("Icon").cloned();
        m.embedded_desktop = Some(text);
    }
    let mut xmls: Vec<_> = nodes
        .iter()
        .filter(|n| {
            let s = n.fullpath.to_string_lossy();
            s.ends_with(".appdata.xml") || s.ends_with(".metainfo.xml")
        })
        .collect();
    xmls.sort_by_key(|n| n.fullpath.components().count());
    if let Some(n) = xmls.first()
        && let Ok(data) = read(&n.fullpath, 2 * 1024 * 1024)
    {
        apply_appstream(&data, m)?;
    }
    // Rank .DirIcon and icons named by the selected desktop entry. Never unpack paths.
    let mut icons: Vec<_> = nodes
        .iter()
        .filter(|n| {
            let p = &n.fullpath;
            p.file_name().is_some_and(|s| s == ".DirIcon")
                || icon_name.as_ref().is_some_and(|name| {
                    p.file_stem()
                        .is_some_and(|s| s == Path::new(name).file_stem().unwrap_or_default())
                        && p.extension().is_some_and(|e| {
                            ["png", "svg", "ico", "webp", "jpg"].iter().any(|s| e == *s)
                        })
                })
        })
        .collect();
    icons.sort_by_key(|n| {
        (
            n.fullpath.file_name().is_none_or(|s| s != ".DirIcon"),
            std::cmp::Reverse(resource_len(&n.inner)),
        )
    });
    for n in icons.iter().take(24) {
        let target = match &n.inner {
            InnerNode::Symlink(link) => {
                let base = n.fullpath.parent().unwrap_or(Path::new("/"));
                let target = base.join(&link.link);
                if target.components().any(|c| c == Component::ParentDir) {
                    continue;
                }
                target
            }
            _ => n.fullpath.clone(),
        };
        if let Ok(data) = read(&target, 8 * 1024 * 1024)
            && let Ok(png) = icon_png(&data)
        {
            fs::create_dir_all(icon_dir)?;
            let dest = icon_dir.join(format!("{id}.png"));
            fs::write(&dest, png)?;
            m.icon = Some(dest);
            break;
        }
    }
    Ok(())
}
fn split_list(value: Option<&String>) -> Vec<String> {
    value
        .map(|s| {
            s.split(';')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn icon_png(bytes: &[u8]) -> Result<Vec<u8>> {
    use image::ImageEncoder;
    let decoded = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut decoded = decoded;
    decoded.limits(limits);
    let rgba = if let Ok(img) = decoded.decode() {
        img.thumbnail(192, 192).to_rgba8()
    } else {
        let mut resolvers = resvg::usvg::Resolvers::default();
        resolvers.image_href.resolve_string = Box::new(|_, _, _| None);
        resolvers.image_href.resolve_data = Box::new(|_, _, _, _| None);
        let tree =
            resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default(), &resolvers)?;
        let mut pix = resvg::tiny_skia::Pixmap::new(192, 192).context("Cannot allocate icon")?;
        let scale = (192. / tree.size().width()).min(192. / tree.size().height());
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
            &mut pix.as_mut(),
        );
        // tiny-skia uses premultiplied alpha; undo for egui/image PNG readers.
        let mut data = pix.take();
        for p in data.as_chunks_mut::<4>().0 {
            if p[3] > 0 {
                for i in 0..3 {
                    p[i] = ((p[i] as u32 * 255) / p[3] as u32).min(255) as u8;
                }
            }
        }
        image::RgbaImage::from_raw(192, 192, data).context("Invalid SVG raster")?
    };
    let mut out = vec![];
    image::codecs::png::PngEncoder::new(&mut out).write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

/// AppStream releases are release history, not proof of the installed version.
pub fn apply_appstream(data: &[u8], m: &mut Metadata) -> Result<()> {
    use quick_xml::{Reader, events::Event};
    let mut reader = Reader::from_reader(data);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<String> = vec![];
    let mut url_type = String::new();
    let mut localized = false;
    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                let tag = e.local_name().as_ref().to_owned();
                localized = e
                    .attributes()
                    .flatten()
                    .any(|a| a.key.as_ref() == "xml:lang");
                if tag == "url" {
                    url_type = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.as_ref() == "type")
                        .map(|a| a.value.into_owned())
                        .unwrap_or_default();
                }
                stack.push(tag);
            }
            Event::Text(t) if !localized => {
                let s = quick_xml::escape::unescape(t.as_ref())?.into_owned();
                match stack.last().map(String::as_str) {
                    Some("name") if stack.len() == 2 => {
                        if !s.trim().is_empty() {
                            m.name = s;
                            m.name_from_filename = false;
                        }
                    }
                    Some("summary") => m.description = Some(s),
                    Some("developer_name") => m.developer = Some(s),
                    Some("name") if stack.iter().any(|s| s == "developer") => m.developer = Some(s),
                    Some("project_license") => m.license = Some(s),
                    Some("url") if url_type == "homepage" => m.website = Some(s),
                    Some("url") if url_type == "vcs-browser" || url_type == "vcs" => {
                        m.repository = Some(s)
                    }
                    _ => {}
                }
            }
            Event::End(_) => {
                stack.pop();
                localized = false;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(())
}

fn resource_len(inner: &InnerNode<backhand::SquashfsFileReader>) -> usize {
    match inner {
        InnerNode::File(f) => f.file_len(),
        _ => 0,
    }
}
