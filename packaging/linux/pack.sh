#!/usr/bin/env bash
# Usage: pack.sh VERSION OUTDIR   (run on Linux/WSL)
set -euo pipefail
VERSION=${1:?VERSION}; OUTDIR=${2:?OUTDIR}
HERE=$(cd "$(dirname "$0")" && pwd); REPO=$(cd "$HERE/../.." && pwd)
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/cargo-target/w5-pkg-linux}
mkdir -p "$OUTDIR"; OUTDIR=$(cd "$OUTDIR" && pwd)
(cd "$REPO/rust" && cargo build --release -p nw-app -j "${JOBS:-4}")
STAGE=$OUTDIR/stage/net-watch; rm -rf "$OUTDIR/stage"; mkdir -p "$STAGE/assets" "$STAGE/icons"
cp "$CARGO_TARGET_DIR/release/net-watch" "$STAGE/"
cp -r "$REPO/app/assets/pets" "$STAGE/assets/pets"
cp "$HERE/net-watch.desktop" "$STAGE/"
cp "$HERE"/icons/net-watch-*.png "$STAGE/icons/"
cp "$HERE/icons/net-watch-256.png" "$STAGE/net-watch.png"
echo "$VERSION" > "$STAGE/VERSION"
tar -czf "$OUTDIR/net-watch-linux-x86_64.tar.gz" -C "$OUTDIR/stage" net-watch
echo "tarball: $OUTDIR/net-watch-linux-x86_64.tar.gz"
if command -v vpk >/dev/null 2>&1; then
  vpk pack --packId NetWatch --packVersion "$VERSION" --packDir "$STAGE" --mainExe net-watch \
    --icon "$HERE/icons/net-watch-256.png" --channel linux --outputDir "$OUTDIR/vpk"
  A=$(ls "$OUTDIR"/vpk/*.AppImage | head -1); cp "$A" "$OUTDIR/NetWatch-linux.AppImage"
  echo "appimage: $OUTDIR/NetWatch-linux.AppImage"
else
  echo "vpk not found: AppImage skipped (CI-only)"
fi
