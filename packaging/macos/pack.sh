#!/usr/bin/env bash
# Usage: pack.sh VERSION OUTDIR   (macOS only; run on macos-latest in CI)
# Env: ICON_SRC (png >=1024px, default app/assets/app-icon.png, falls back to a pet icon)
#      VPK_ARGS (extra vpk pack args, e.g. signing flags)
set -euo pipefail
VERSION="${1:?usage: pack.sh VERSION OUTDIR}"
OUTDIR="${2:?usage: pack.sh VERSION OUTDIR}"
[[ "$(uname -s)" == Darwin ]] || { echo "pack.sh runs on macOS only" >&2; exit 1; }
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
mkdir -p "$OUTDIR"; OUTDIR="$(cd "$OUTDIR" && pwd)"
WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
BUILD="${GITHUB_RUN_NUMBER:-1}"

# 1. build both archs, lipo
for T in aarch64-apple-darwin x86_64-apple-darwin; do
  rustup target add "$T"
  cargo build --release --locked --manifest-path "$ROOT/rust/Cargo.toml" -p nw-app --target "$T"
done
TD="${CARGO_TARGET_DIR:-$ROOT/rust/target}"
lipo -create -output "$WORK/net-watch" \
  "$TD/aarch64-apple-darwin/release/net-watch" "$TD/x86_64-apple-darwin/release/net-watch"

# 2. icns from png (sips + iconutil)
ICON_SRC="${ICON_SRC:-$ROOT/app/assets/app-icon.png}"
[[ -f "$ICON_SRC" ]] || ICON_SRC="$ROOT/app/assets/pets/chicken/icon.png"
IS="$WORK/net-watch.iconset"; mkdir "$IS"
for S in 16 32 128 256 512; do
  sips -z $S $S "$ICON_SRC" --out "$IS/icon_${S}x${S}.png" >/dev/null
  sips -z $((S*2)) $((S*2)) "$ICON_SRC" --out "$IS/icon_${S}x${S}@2x.png" >/dev/null
done
iconutil -c icns "$IS" -o "$WORK/net-watch.icns"

# 3. assemble bundle
APP="$WORK/NetWatch.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/assets"
cp "$WORK/net-watch" "$APP/Contents/MacOS/net-watch"; chmod +x "$APP/Contents/MacOS/net-watch"
cp -R "$ROOT/app/assets/pets" "$APP/Contents/Resources/assets/pets"
cp "$WORK/net-watch.icns" "$APP/Contents/Resources/net-watch.icns"
sed -e "s/@VERSION@/$VERSION/g" -e "s/@BUILD@/$BUILD/g" "$HERE/Info.plist" > "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist"

# 4. ad-hoc sign
codesign -s - --deep --force "$APP"
codesign --verify --deep "$APP"

# 5. velopack: .pkg installer + update feed (packDir ending .app is used as-is)
# shellcheck disable=SC2086
vpk pack --packId NetWatch --packVersion "$VERSION" --packTitle "Net Watch" \
  --packDir "$APP" --mainExe net-watch --icon "$WORK/net-watch.icns" \
  --channel osx --outputDir "$OUTDIR" ${VPK_ARGS:-}

# 6. plain zip of the .app
ditto -c -k --keepParent "$APP" "$OUTDIR/NetWatch-macos.zip"
ls -l "$OUTDIR"
