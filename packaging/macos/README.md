# macOS packaging (CI only)

`pack.sh VERSION OUTDIR` runs on `macos-latest` (needs Xcode CLT, rustup, `vpk`: `dotnet tool install -g vpk`).
Steps: build aarch64 + x86_64, `lipo` universal, icns via `sips`+`iconutil` (source `app/assets/app-icon.png`, falls back to a pet icon),
assemble `NetWatch.app` from `Info.plist` (`@VERSION@`/`@BUILD@` filled), ad-hoc `codesign -s - --deep --force`,
`vpk pack --packId NetWatch --channel osx` -> `NetWatch-osx-Setup.pkg` + update feed (`releases.osx.json`, nupkg),
then `NetWatch-macos.zip` via `ditto -c -k --keepParent`.

Menu-bar style app: `LSUIElement=true`, no Dock icon. Minimum macOS 12. Bundle id `com.shawnbhs.netwatch`.

## Vpk flags used (docs.velopack.io/reference/cli/content/vpk-osx, vpk 1.2.161)
`--packId --packVersion --packTitle --packDir --mainExe --icon --channel --outputDir`; `--packDir` ending `.app` is copied as-is
(docs.velopack.io/packaging/operating-systems/macos). Signing/notarization: pass `VPK_ARGS="--signAppIdentity ... --signInstallIdentity ... --notaryProfile ..."`.

## Gatekeeper first run (unsigned / ad-hoc builds)
Apple requires signing + notarization for a clean launch; these builds are ad-hoc signed only.
- `.zip`: unzip, move `NetWatch.app` to Applications, **right-click -> Open -> Open** (once).
- `.pkg`: right-click -> Open -> Open; or System Settings -> Privacy & Security -> "Open Anyway".
- Terminal alternative: `xattr -dr com.apple.quarantine /Applications/NetWatch.app`.
