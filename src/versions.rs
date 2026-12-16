//! Conservative version hints from publisher-provided AppImage filenames.

/// Accept a single dotted numeric version, optional v prefix and build/prerelease.
/// Architecture numbers and ambiguous filenames are deliberately not versions.
pub fn from_appimage_filename(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let stem = name.get(..lower.strip_suffix(".appimage")?.len())?;
    let bytes = stem.as_bytes();
    let mut found = None;
    for (start, c) in stem.char_indices() {
        if start > 0 && !matches!(bytes[start - 1], b'-' | b'_' | b' ') {
            continue;
        }
        let mut pos = start + usize::from(matches!(c, 'v' | 'V'));
        let first = pos;
        while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == first {
            continue;
        }
        let mut dots = 0;
        while bytes.get(pos) == Some(&b'.') {
            pos += 1;
            let digit = pos;
            while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
                pos += 1;
            }
            if pos == digit {
                pos -= 1;
                break;
            }
            dots += 1;
        }
        if !(1..=5).contains(&dots)
            || bytes
                .get(pos)
                .is_some_and(|b| !matches!(b, b'-' | b'_' | b' ' | b'+'))
        {
            continue;
        }
        if let Some(separator @ (b'-' | b'+')) = bytes.get(pos).copied() {
            let end = stem[pos + 1..]
                .find(['-', '_', ' '])
                .map_or(stem.len(), |n| pos + 1 + n);
            let suffix = &stem[pos + 1..end];
            let tag = suffix.to_ascii_lowercase();
            let known = [
                "alpha", "beta", "rc", "pre", "preview", "dev", "nightly", "snapshot",
            ]
            .iter()
            .any(|prefix| {
                tag.strip_prefix(*prefix).is_some_and(|rest| {
                    rest.is_empty()
                        || rest.starts_with('.')
                        || rest.starts_with(|c: char| c.is_ascii_digit())
                })
            });
            if !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.')
                && (separator == b'+' || suffix.bytes().all(|b| b.is_ascii_digit()) || known)
            {
                pos = end;
            }
        }
        let version = &stem[first..pos];
        if version.len() > 96 || found.is_some() {
            return None;
        }
        found = Some(version.to_owned());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_versions_builds_channels_and_architectures() {
        for (name, version) in [
            ("TuxScale-2.0.3-x86_64.AppImage", "2.0.3"),
            ("LM-Studio-0.4.31-1-x64.AppImage", "0.4.31-1"),
            ("Some App_v1.2.3+7_aarch64.aPpImAgE", "1.2.3+7"),
            ("App-1.2.3-rc.1-x86_64.AppImage", "1.2.3-rc.1"),
            ("App-2026.12.16-linux.AppImage", "2026.12.16"),
        ] {
            assert_eq!(
                from_appimage_filename(name).as_deref(),
                Some(version),
                "{name}"
            );
        }
        for name in [
            "App-x86_64.AppImage",
            "App-64.AppImage",
            "App-vulkan.AppImage",
            "App-1.2-to-2.3.AppImage",
            "App-1.2.exe",
            "App-1.2garbage.AppImage",
            "App-1.2.-x64.AppImage",
        ] {
            assert_eq!(from_appimage_filename(name), None, "{name}");
        }
    }
}
