#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
test "$(uname -m)" = x86_64 || { echo 'This runtime lock is for x86_64. Pin the matching upstream runtime for your architecture.' >&2; exit 1; }
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --locked --bin appvault --example package
target_dir=${CARGO_TARGET_DIR:-target}
mkdir -p dist packaging/AppDir/usr/bin packaging/AppDir/usr/lib packaging/AppDir/usr/share/metainfo packaging/AppDir/usr/share/applications packaging/AppDir/usr/share/pixmaps
cp "$target_dir/release/appvault" packaging/AppDir/usr/bin/
# Clear the previous branding in a reused staging directory.
rm -f packaging/AppDir/appvault.desktop packaging/AppDir/appvault.svg
cp packaging/io.appvault.AppVault.desktop packaging/AppDir/
cp packaging/io.appvault.AppVault.desktop packaging/AppDir/usr/share/applications/
cp "Sync Package A Icon.png" packaging/AppDir/io.appvault.AppVault.png
cp "Sync Package A Icon.png" packaging/AppDir/.DirIcon
cp "Sync Package A Icon.png" packaging/AppDir/usr/share/pixmaps/io.appvault.AppVault.png
cp packaging/io.appvault.AppVault.metainfo.xml packaging/AppDir/usr/share/metainfo/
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
