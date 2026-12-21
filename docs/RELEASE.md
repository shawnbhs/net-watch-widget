# Releasing Net Watch (GitHub Release, Windows + Linux + macOS)

## Steps

Also add the new version to `CHANGELOG.md` before tagging. Release notes start from `docs/download/RELEASE-NOTES-TEMPLATE.md`.

1. Bump `version` under `[workspace.package]` in `rust/Cargo.toml` (e.g. `0.2.1`). Commit and push to the release branch.
2. Tag the same version with a leading `v` and push the tag:
   ```
   git tag v0.2.1
   git push origin v0.2.1
   ```
3. `.github/workflows/release.yml` runs on the tag:
   - `version-check`: fails with a clear error unless tag (minus `v`) == `rust/Cargo.toml` version. Fix: bump/re-tag.
   - `release` matrix, one channel at a time (`win`, `linux`, `osx`): build, `vpk pack`, `vpk upload github --publish --tag vX.Y.Z --channel <ch>`, then upload fixed-name assets.
   - `osx` is `continue-on-error`: a macOS failure never blocks win/linux.
4. Manual run: Actions > release > Run workflow, input version without `v` (the same Cargo.toml check applies; the tag `vX.Y.Z` must be creatable).

## Assets on the Release

| Channel | Files |
|---|---|
| win | `NetWatch-win-Setup.exe`, `NetWatch-win-Portable.zip`, `NetWatch-<ver>-full.nupkg` (+ delta), `releases.win.json`, `RELEASES`, `assets.win.json` |
| linux | `NetWatch-linux.AppImage`, `net-watch-linux-x86_64.tar.gz`, nupkg, `releases.linux.json` |
| osx (best effort) | `NetWatch-osx-Setup.pkg`, `NetWatch-macos.zip`, `releases.osx.json` |

## How the in-app updater finds it

`nw-updater` reads `https://github.com/shawnbhs/net-watch-widget/releases/latest/download/releases.<channel>.json`
(`win` / `linux` / `osx`, from `CHANNEL`), then downloads the `.nupkg` named in that feed from the same release.
Only `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com` over https are allowed.
So the latest release must contain `releases.<channel>.json` plus its nupkg: that is exactly what `vpk upload github` publishes.
A release must be **published** (not draft/pre-release) to count as "latest".

## Local dry run (Windows)

```
cd rust; cargo build --release -p nw-app
dotnet tool install vpk --version 1.3.39-g8d2844f --tool-path <dir>   # NOT global; put <dir> on PATH
pwsh packaging/windows/pack.ps1 -Version 0.2.0 -OutDir <out> -ExePath <target>/release/net-watch.exe
```
The vpk version must equal the `velopack` crate in `rust/Cargo.lock` (pinned as `VPK_VERSION` in release.yml).
Linux: `packaging/linux/pack.sh VERSION OUTDIR` (needs vpk on PATH for the AppImage).

## Caveats

- Delta packages: the updater only reads the latest release, so a delta referencing an older release falls back to the full package.
- Unsigned installers: Windows SmartScreen will warn.
- If a vpk upload for a later channel conflicts with the existing release, re-run only the failed matrix job.
