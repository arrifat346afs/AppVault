#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
test "$(uname -m)" = x86_64 || { echo 'This runtime lock is for x86_64. Pin the matching upstream runtime for your architecture.' >&2; exit 1; }
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
if test "${GITHUB_REF_TYPE:-}" = tag && test "${GITHUB_REF_NAME:-}" != "v$version"; then
    echo 'Release tag must match the Cargo.toml version (v<version>).' >&2
    exit 1
fi
cargo build --release --locked --bin appvault --example package
target_dir=${CARGO_TARGET_DIR:-target}
mkdir -p dist packaging/AppDir/usr/bin packaging/AppDir/usr/lib packaging/AppDir/usr/share/metainfo packaging/AppDir/usr/share/applications packaging/AppDir/usr/share/pixmaps
cp "$target_dir/release/appvault" packaging/AppDir/usr/bin/
# Clear the previous branding in a reused staging directory.
rm -f packaging/AppDir/appvault.desktop packaging/AppDir/appvault.svg
python3 - "$version" <<'PY'
import datetime, pathlib, sys, xml.etree.ElementTree as ET
version=sys.argv[1]
root=pathlib.Path('packaging/AppDir')
desktop=pathlib.Path('packaging/io.appvault.AppVault.desktop').read_text()
desktop='\n'.join('X-AppImage-Version='+version if line.startswith('X-AppImage-Version=') else line for line in desktop.splitlines())+'\n'
for dest in [root/'io.appvault.AppVault.desktop', root/'usr/share/applications/io.appvault.AppVault.desktop']:
    dest.write_text(desktop)
tree=ET.parse('packaging/io.appvault.AppVault.metainfo.xml')
release=tree.find('./releases/release')
release.set('version',version)
release.set('date',datetime.date.today().isoformat())
tree.write(root/'usr/share/metainfo/io.appvault.AppVault.metainfo.xml',encoding='utf-8',xml_declaration=True)
PY
cp "Sync Package A Icon.png" packaging/AppDir/io.appvault.AppVault.png
cp "Sync Package A Icon.png" packaging/AppDir/.DirIcon
cp "Sync Package A Icon.png" packaging/AppDir/usr/share/pixmaps/io.appvault.AppVault.png
# libgcc is the only non-glibc link dependency. GL, EGL, XKB and compositor
# libraries must come from the host, so they match its graphics stack.
libgcc=$(ldd "$target_dir/release/appvault" | awk '/libgcc_s.so.1/ {print $3}')
if test -n "$libgcc"; then cp "$libgcc" packaging/AppDir/usr/lib/; fi
cat > packaging/AppDir/AppRun <<'APPRUN'
#!/bin/sh
APPDIR=${APPDIR:-$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)}
export LD_LIBRARY_PATH="$APPDIR/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$APPDIR/usr/bin/appvault" "$@"
APPRUN
chmod +x packaging/AppDir/AppRun
task_tmp=$(mktemp -d)
trap 'rm -rf "$task_tmp"' EXIT
python3 - "$task_tmp/runtime" <<'PY'
import hashlib, json, pathlib, sys, urllib.request
lock=json.loads(pathlib.Path('packaging/runtime.lock').read_text())
with urllib.request.urlopen(lock['url'],timeout=60) as response:
    data=response.read(4*1024*1024)
if hashlib.sha256(data).hexdigest()!=lock['sha256']:
    raise SystemExit('Runtime checksum changed. Review upstream and deliberately refresh packaging/runtime.lock.')
pathlib.Path(sys.argv[1]).write_bytes(data)
PY
"$target_dir/release/examples/package" "$task_tmp/runtime" packaging/AppDir "dist/AppVault-$version-x86_64.AppImage"
cp "$target_dir/release/appvault" "dist/appvault-$version-linux-x86_64"
chmod +x "dist/appvault-$version-linux-x86_64"
(cd dist && sha256sum "AppVault-$version-x86_64.AppImage" "appvault-$version-linux-x86_64" > SHA256SUMS)
echo "Release artifacts are in dist/"
