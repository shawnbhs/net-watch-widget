# Changelog

## 0.3.0

- New DNS sheet: change the system DNS with one click, go back to the previous
  DNS or to automatic, test speed, check a site and find why it does not open.
- 11 DNS services built in: Shecan, Electro, Begzar, Radar, 403, Cloudflare,
  Google, Quad9, AdGuard, OpenDNS and Control D. You can add your own.
- Per-site DNS rules, a DNS per network, and encrypted DNS on Windows.
- A DNS that does not answer is undone and your earlier DNS is put back.
- AI requests: any DNS change closes the VPN gate until the route is checked
  again. AI host names are not looked up with the system DNS, and hosts behind
  Cloudflare must prove the country on the same connection before a token is sent.
  For the other hosts, a check from the same local address must prove it.
- A slow AI request is no longer cut by a routine check of the same route.
- Network cut: a restore that failed is reported, not shown as up.
- Linux: the D-Bus library with known security flaws is gone. The saved vault key
  is found as before.
- A sign-in started by the widget stops when the VPN drops.

Known limits: `Previous` on a Linux system that uses systemd-resolved with a
separate DHCP client may need a reconnect. Changing the DNS on macOS was only
tested automatically, not by hand.

## 0.2.8

- Windows: adding a Claude or Codex account works without a `.env`. The CLI is
  found on this machine or inside the default WSL distro.
- macOS: a new Claude login is saved. The isolated sign-in had no keychain, so
  the CLI dropped the login after the browser step.
- macOS and Linux: CLIs in the usual per-user folders are found even when the
  widget starts from Finder, a desktop file or autostart.
- `.env` is also read from the app data folder, so updates no longer remove it.

## 0.2.1

- Update notification: desktop notification + **Update** card (compact and
  full) when a new release exists; one click downloads and restarts.
- Autostart on install (once; turning it off in the OS sticks), removed on
  uninstall.
- Windows: no console window next to the widget; CLI routes re-attach to the
  parent terminal.
- Windows: drag works again (released GPUI's mouse capture before the OS move loop).
- Lock button turns accent blue while locked.
- New app icon (Wi-Fi arcs, navy + cyan) for Windows, macOS and Linux
  (`packaging/gen_icon.py`).

## 0.2.0 — first Rust-only release

- Removed the Electron + React app and the Python sidecar. The whole app is
  now one Rust binary, `net-watch` (42 crates under `rust/crates`). The old
  code stays in git history under the tag `legacy-electron-python`.
- Windows, macOS and Linux (X11 recommended) from one codebase.
- Install and update through Velopack: `NetWatch-win-Setup.exe`,
  `NetWatch-osx-Setup.pkg`, `NetWatch-macos.zip`, `NetWatch-linux.AppImage`,
  `net-watch-linux-x86_64.tar.gz`. In-app **Update available — Accept**.
- Data folder `net-watch-rs` (old `net-watch-ui`); the old folder is never
  deleted. `net-watch migrate detect|plan|apply --yes|rollback FILE` moves
  autostart and imports `export-for-rust.json`.
- `aiacct` is now `net-watch acct <verb>`.
- Pet assets moved to `assets/pets`.
- Docs rewritten for the Rust layout. `docs/CHANGES-this-cycle.md` removed;
  its history is summarised below.

## 0.1.x — Rust rewrite, in parallel with the Electron app

- 0.1.2: the three channels' vpk uploads merged into one release.
- 0.1.1: executable pack scripts, deterministic debounce test.
- Cross-platform backends (Linux X11, macOS), shimeji packs and pet maker,
  migration tool, CI / release / security workflows.

## Electron-era history (up to 0.1.0)

Summary of the former `docs/CHANGES-this-cycle.md`, kept in git history:

- **Multiple AI accounts.** Vault with removal records ("forgotten"), isolated
  per-provider login sandbox, `aiacct` doctor/repair; only Claude Code and
  OpenAI Codex report usage.
- **Per-display physical sizing.** Real panel PPI read from EDID so widget and
  pets keep the same physical size on every monitor
  ([docs/multi-monitor-sizing.md](docs/multi-monitor-sizing.md)).
- **Pet engine hardening.** Regression harness for the pet engine and a set of
  clipping / placement fixes across displays.
