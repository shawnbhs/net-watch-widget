# Install Net Watch

Download from <https://github.com/shawnbhs/net-watch-widget/releases/latest>.
Builds are **not code-signed yet**; each OS warns once on first launch.

| OS | Recommended | Alternative |
|---|---|---|
| Windows 10/11 | `NetWatch-win-Setup.exe` | `NetWatch-win-Portable.zip` |
| Linux x86_64 | `NetWatch-linux.AppImage` | `net-watch-linux-x86_64.tar.gz` |
| macOS 12+ | `NetWatch-osx-Setup.pkg` | `NetWatch-macos.zip` |

## Windows

1. Run `NetWatch-win-Setup.exe`.
2. SmartScreen "Windows protected your PC": click **More info**, then **Run anyway**.
3. Portable: unzip `NetWatch-win-Portable.zip` anywhere and run the exe. It has no installer, so in-app update may be unavailable; download the new zip instead.

Data: `%APPDATA%\net-watch-rs`.

## macOS

1. Run the `.pkg`, or unzip `NetWatch-macos.zip` and drag `NetWatch.app` to Applications.
2. Gatekeeper blocks the first launch (ad-hoc signed only). **Right-click** the app (or `.pkg`) -> **Open** -> **Open**. Or System Settings -> Privacy & Security -> **Open Anyway**.
3. Terminal alternative: `xattr -dr com.apple.quarantine /Applications/NetWatch.app`.

It is a menu-bar style app (no Dock icon). Data: `~/Library/Application Support/net-watch-rs`.

## Linux

AppImage:

```sh
chmod +x NetWatch-linux.AppImage
./NetWatch-linux.AppImage
```

If it will not start, install FUSE 2 (Debian/Ubuntu: `sudo apt install libfuse2`), or run it with `--appimage-extract-and-run`.

Tarball: `tar -xzf net-watch-linux-x86_64.tar.gz` creates `net-watch/` holding the `net-watch` binary, `assets/pets/`, `icons/`, `net-watch.desktop`, `net-watch.png` and `VERSION`. Run `./net-watch/net-watch`. Copy `net-watch.desktop` to `~/.local/share/applications/` for a menu entry (the `Exec=net-watch` line needs the binary on `PATH`, or edit it to the full path).

Data: `$XDG_CONFIG_HOME/net-watch-rs`, else `~/.config/net-watch-rs`.

### X11 vs Wayland

**X11 is recommended.** In a pure Wayland session (no XWayland) the app cannot control windows from the client side: always-on-top, click-through and window placement/foreground detection are disabled (a warning is logged). Under XWayland they work. To get full behaviour, log in with an X11 session.

## Configuration

Optional `.env` (`KEY=VALUE`) goes in the same folder as the executable. See the README, "Configuration".

## Updating

Channels: `win`, `linux`, `osx` (one feed per OS, read from the GitHub Releases `releases.<channel>.json`).

- In app: **Update available - Accept** downloads from GitHub and restarts. Only stable releases are offered.
- Manual: download the new file for your OS and install over the old one. Settings are kept.

## Uninstalling

- Windows: Settings -> Apps -> Net Watch (or delete the portable folder).
- macOS: delete `NetWatch.app`.
- Linux: delete the AppImage or the extracted `net-watch/` folder and any `.desktop` file you copied.
- Optional: delete the data folder listed above. It holds your settings and `accounts.json` (live credentials), so delete it only if you want them gone.

## Moving from the Electron version

Since 0.2.0 the repo is Rust-only; the Electron + Python app lives under the git tag `legacy-electron-python`.

The new app runs side by side with the old one, in its own data folder (`net-watch-rs`; the old one is `net-watch-ui`). The old widget writes `export-for-rust.json` (pets, mini-bar AI choice) for import.

```sh
net-watch migrate detect            # what old install was found
net-watch migrate plan              # dry run, changes nothing
net-watch migrate apply --yes       # backs up, applies, writes a rollback file
net-watch migrate rollback FILE     # undo using that rollback file
```

`apply` refuses to run without `--yes`. The rollback file is written under the app data `migration/` folder (`migration/<timestamp>.json`). Migration never deletes your data: the old folder stays; remove the old app by hand when satisfied.
