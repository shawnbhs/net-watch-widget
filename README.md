# Net Watch

An always-on-top desktop widget that answers, at a glance:
**am I on the VPN, is the connection healthy, and how much of my AI plan is
left?** It runs on Windows, Linux and macOS and is a single native Rust
program: no Python, no Node, no browser engine to install.

> **Version 0.2.0 is the first Rust-only release.** The old Electron + React
> app and its Python sidecar are gone from the tree. They stay reachable in git
> history under the tag `legacy-electron-python`. See
> [What changed in 0.2.0](#what-changed-in-020--migrating-from-the-old-electron-app)
> and the [CHANGELOG](CHANGELOG.md).

It has three views of the same data, and you move between them with a click:

**Mini bar** — a tab docked to an edge of the screen:

<img src="docs/mini-bar.png" alt="The mini bar docked to the top edge of the screen" width="640">

<table>
  <tr>
    <th>Compact</th>
    <th>Full</th>
  </tr>
  <tr>
    <td valign="top"><img src="docs/compact.png" alt="The widget in compact mode" width="320"></td>
    <td valign="top"><img src="docs/full.png" alt="The widget in full mode" width="320"></td>
  </tr>
</table>

---

## Download

Always the newest stable release, straight from GitHub Releases:

| OS | Recommended | Alternative |
|---|---|---|
| Windows 10 / 11 | [`NetWatch-win-Setup.exe`](https://github.com/shawnbhs/net-watch-widget/releases/latest/download/NetWatch-win-Setup.exe) | `NetWatch-win-Portable.zip` (on the release page) |
| macOS 12+ | [`NetWatch-osx-Setup.pkg`](https://github.com/shawnbhs/net-watch-widget/releases/latest/download/NetWatch-osx-Setup.pkg) | [`NetWatch-macos.zip`](https://github.com/shawnbhs/net-watch-widget/releases/latest/download/NetWatch-macos.zip) |
| Linux (x86_64) | [`NetWatch-linux.AppImage`](https://github.com/shawnbhs/net-watch-widget/releases/latest/download/NetWatch-linux.AppImage) | [`net-watch-linux-x86_64.tar.gz`](https://github.com/shawnbhs/net-watch-widget/releases/latest/download/net-watch-linux-x86_64.tar.gz) |

All releases: <https://github.com/shawnbhs/net-watch-widget/releases>.
Step-by-step per OS: [docs/download/INSTALL.md](docs/download/INSTALL.md).

### First run

After install the widget **starts with your computer** automatically (Windows
`Run` key, macOS LaunchAgent, Linux `~/.config/autostart`). Turn it off the
normal OS way (Windows: Settings → Apps → Startup); the widget never turns it
back on. Uninstalling removes it.

The builds are **not code-signed yet**, so each OS warns you once.

- **Windows** — SmartScreen shows "Windows protected your PC". Click
  **More info**, then **Run anyway**.
- **macOS** — Gatekeeper blocks the first launch. **Right-click** the app (or
  the `.pkg`), choose **Open**, then confirm **Open** again. It is a menu-bar
  style app with no Dock icon.
- **Linux** — `chmod +x NetWatch-linux.AppImage`, then run it. **X11 is
  recommended.** Under pure **Wayland** always-on-top, click-through and window
  placement are limited (see [INSTALL.md](docs/download/INSTALL.md#x11-vs-wayland)).

### Updates

- **In the app:** the widget checks GitHub when it starts and every 6 hours
  (or now, with the footer's update button). When a newer stable release
  exists you get a small **desktop notification** ("Net Watch X.Y.Z is
  available"), a dot on the update button, and an **Update** card in both the
  compact and full view. Press **Update**: it downloads from GitHub and
  restarts the widget on the new version. **Later** hides the card until the
  next check. Updates are delivered by [Velopack](https://velopack.io)
  through three channels (`win`, `linux`, `osx`), one per OS.
- **Manually:** download the file for your OS from
  [Releases](https://github.com/shawnbhs/net-watch-widget/releases/latest)
  and install it over the old one. Settings are kept.
- The Windows portable zip and a plain `cargo run` build have no installer, so
  in-app update is unavailable there; download the new file instead.

Only stable releases are offered. The update check reads the GitHub Releases
feed only.

---

## Languages & tech stack

The repository is Rust. GitHub's language bar after the cleanup shows:

| Language | Where | Why |
|---|---|---|
| **Rust** (all application code) | `rust/`, 42 crates, edition 2024 | the whole app, CLI, updater, migration tool |
| Shell | `packaging/linux/*.sh`, `packaging/macos/pack.sh` | build AppImage / tarball / `.app` + `.pkg` |
| PowerShell | `packaging/windows/pack.ps1` | build the Windows installer |
| YAML | `.github/workflows/*.yml` | CI, security scans, release |

No JavaScript, TypeScript, Python or HTML remains in the source tree. Main
building blocks (versions pinned in `rust/Cargo.toml`): **GPUI** (`gpui`,
`gpui_platform`) for the UI, **Velopack** for install and update, `ureq` +
`rustls` for HTTPS, `rusqlite` (bundled SQLite), `windows` (Win32), `x11rb`
(Linux), `objc2` (macOS), `keyring`, `clap`.

---

## Contents

- [What it shows](#what-it-shows)
- [Using it](#using-it)
- [Pets](#pets)
- [Shimeji packs and custom pets](#shimeji-packs-and-custom-pets)
- [Configuration](#configuration)
- [AI usage tracking](#ai-usage-tracking)
- [Multiple AI accounts](#multiple-ai-accounts)
- [What changed in 0.2.0 / migrating from the old Electron app](#what-changed-in-020--migrating-from-the-old-electron-app)
- [Building from source](#building-from-source)
- [Architecture](#architecture)
- [Privacy and security](#privacy-and-security)
- [Troubleshooting](#troubleshooting)
- [License](#license)

---
## What it shows

**Mini bar** — a tab docked to an edge of the screen, out of the way of
everything: a dial each for CPU, RAM and GPU, a dial for each AI you have chosen
to show, the ping, your public IP with its exit country beside it, the adapter
dot and the VPN chip. It sits on the top, bottom, left or right edge — a row on
the top and bottom, a column down a side — at either end of that edge or in the
middle of it. Click it to open the widget; drag it to move it, including onto a
different edge. Nothing is labelled at this size — hover a dial for its name —
because the point of it is to be glanceable, not readable.

The CPU, RAM and GPU dials are always there, showing a dash until they have a
reading. The AI dials are your choice — none at first, added with the round
**+** — so the tab is as long as what you asked it to show. See
[Choosing which AI usage to show](#choosing-which-ai-usage-to-show). It is the
mode the widget reopens in if it was the mode you left it in.

**Compact mode** — a short summary. A title row with the clock and the VPN
chip; a card with the exit country, public IP, ping and ISP; the Runflare
address and the local address / gateway side by side; CPU / RAM / GPU bars; and
bars for the AIs you have chosen, the same choice as the mini bar.

**Full mode** — everything above plus:

| Section | Contents |
|---|---|
| Network | public IP and the Runflare address, each with its country; local IP and gateway |
| Latency | round-trip time and packet loss to two hosts |
| Hardware | CPU, RAM, GPU |
| Timezone | system timezone against the timezone of your exit IP |
| AI usage | every AI account you have added, with quota percentages and reset countdowns — see [Multiple AI accounts](#multiple-ai-accounts) |
| DNS | Change the system DNS in one click, go back to the previous one, test speed, find why a site does not open |
| Quick checks | ASN, ISP, proxy/VPN and datacenter detection, hostname, DNS, a connection score |
| Pets | the roster and settings for the optional pets |

The title row in compact and full mode carries the local clock, a second clock
on Tehran time (`THR`), and the VPN chip — `VPN`, `Direct`, or a dash until the
first pair of IP lookups is in.

The VPN indicator is not a guess from the IP alone: it cross-checks the
country reported by a geo-IP lookup against Cloudflare's own edge report, and
flags a mismatch between the two rather than trusting either one.

**A changed exit address turns its card red.** If either the public IP or the
Runflare address moves, that card gets a red border and pulses three times, then
holds the red for a minute — long enough to still be there when you next glance
over. Hover it to see what the address was before. Only a move between two real
addresses counts: a failed lookup is not a move, so a network hiccup will not
cry wolf.

**Pets**, if you want them — pixel animals that either walk the tops of the
cards and hop between them, or leave the widget and roam the desktop. Off until
you add one. See [Pets](#pets).

---


---

## Using it

- **Drag the title bar** (compact / full) or the tab (mini bar) to move it.
  Position is remembered. The **lock** button in the footer turns blue when the
  position is locked; dragging does nothing until you unlock it.
- **Drag the bottom-right corner** to resize it — the whole widget scales, text
  and all. Double-click that corner to go back to normal size.
- **Right-click anywhere** to switch between compact and full. On the mini
  bar, right-click opens the widget.
- **Click a readout** — either IP, the local address, the gateway, a latency
  figure — to copy it.

The footer starts with the adapter dot and its state (*network up*,
*network cut*, *working…*). The buttons after it, left to right: resize, mini
bar, compact/full, lock position, network toggle, refresh, quit. Hover any of
them for a tooltip; the stateful ones name the action they will perform, so the
network button reads "Cut network" while you are connected and "Restore
network" while you are not.

### Resizing it

The grip in the bottom-right corner scales the entire widget — type, icons,
bars, the lot — rather than stretching the panels, because the layout is a
fixed-width column of hand-picked type sizes and a wider one would only leave
small text stranded in the middle of big panels. Double-click the grip to
return to 100%. The size is remembered, and the mini bar inherits it.

The corner is a small target, so the **resize** button in the footer opens a
full-width bar that does the same thing: drag anywhere along it, and it shows
the current size and how large this screen allows. The mini bar has its own
small grip at the end of the tab, with the same drag and the same double-click
reset.

It grows as large as the current screen can hold, and shrinks to 35%. Below
92% the frosted panels are switched off and the cards are drawn without them:
each frosted panel is a separate window, Windows will not make a window
shorter than 39 pixels, and below that point the frost behind the thinnest
cards would stand proud of them.

### The mini bar

The ↑ button collapses the widget to a tab on the edge of the screen.
**Click the tab** to open it again — it returns to wherever you had dragged the
widget, not to the edge. Locking the position stops the drag but not the click.

**Drag the tab** to move it. Letting go parks it on the nearest of twelve
docks: the top, bottom, left or right edge, at the start, the middle or the end
of it. It changes shape to suit — a row along the top or bottom, a column down a
side — and it can be carried to another monitor on the way. On the bottom edge
the tab sits on top of the taskbar, never over it.

**Click the IP on the tab** to copy it; the digits change colour briefly to say
it worked. A drag that starts on the IP still moves the tab, and a click
anywhere else on the tab still opens the widget. If the exit address changes,
the tab turns red the same way the IP card does.

The tab deliberately overhangs its edge by a few pixels. Windows rounds the
corners of the frosted panel behind it and gives no way to ask for square ones,
so the overhang is what puts that rounding out of sight and lets the tab meet
the edge cleanly.

### Choosing which AI usage to show

The mini bar and the compact view show no AI usage until you pick it, because
which plans matter is yours to say, and an unused account's dial is only noise.
Compact says so: *"Press + to choose which AI usage to show"*.

The round **+** opens a list of every AI that has an account in the widget —
see [Multiple AI accounts](#multiple-ai-accounts) for adding one. While it is
open the tab grows to hold it, and the **+** turns into **×**.

- Tick an AI to show its current usage window (the 5-hour one, for Claude and
  Codex).
- Tick **week** beside it to add that AI's weekly window as well. On the mini
  bar it is a second, thinner ring; in compact it is a second, lighter bar.
- Nothing changes until you press the blue **Save** in the box. **Cancel**, the
  **×**, or Escape closes it and throws the ticks away, so browsing the list
  never changes what is shown.

The choice is shared: the mini bar and compact view always show the same AIs.
It is kept in the widget's own settings, so it survives a restart, and the
data process never sees it.

Each AI is drawn in its own brand colour — Claude orange, Codex blue, the
others their own — and the ring or bar keeps that colour at any level, so you
can always tell which AI it is. The warning goes on the number instead: it turns
amber from 70% and red from 90%.

### Full-screen apps

The widget stays above every normal window, and is put back on top whenever
another window takes the foreground, so a window opened later cannot bury it.

The one exception is a full-screen app on the same monitor: a game, a
full-screen video player, a browser in F11 or a YouTube video in full screen,
a terminal in F11. While that window is in front the widget hides; alt+tab,
Esc or F11 again brings it straight back. A maximised window with a title bar
does not count. Full screen on another monitor does not hide it either, and
neither does Windows' own alt+tab or Task View screen. To avoid flicker while a
window resizes into full screen, it hides only after the full screen has held
for 0.7 s, and comes back 0.25 s after you switch to another window (1.2 s
when the same window just leaves full screen). Set
`NET_WATCH_FULLSCREEN_HIDE=0` to keep it visible always.

### Diagnostic log

The shell keeps one day of events in
`<app data>\logs\net-watch.log` (Windows `%APPDATA%\net-watch-rs\logs\net-watch.log`; Linux `~/.config/net-watch-rs/logs/`; macOS `~/Library/Application Support/net-watch-rs/logs/`): start and quit, errors, sleep,
wake, lock, monitors added or removed, the widget being moved back on screen,
Show desktop, and every full-screen hide and show. Read it when the widget
went missing.

The day starts at 05:30. At that time the file becomes
`net-watch.yesterday.log`, replacing the previous one, and a new file starts,
so there are never more than two days on disk. If the laptop was off or
asleep at 05:30, the cut happens the first moment the widget runs again:
start-up, wake, unlock, or the next write. A day is capped at 8 MB.
`NET_WATCH_LOG_ROTATE=HH:MM` moves the cut.

### Quick checks and AI usage

**Quick checks** fill themselves in a second or two after launch, and again
whenever your public IP changes. **Run** re-runs them on demand and **Clear**
blanks them. The five pills below open that IP in an external lookup.

Hover any usage figure -- a ring on the tab, a meter in the compact view or a
row in the full view -- for the same line: provider, window, percent used and
how long until it refills, e.g. `Claude Code · week · 32% · resets in 4d 12h`.

**AI usage** polls each provider on its own schedule: Codex every 60 seconds,
Claude every 3 minutes, every other provider every 5 minutes. The ↻ beside the
heading forces a poll, at most once every 30 seconds, and never while a
provider has told the widget to back off. See
[AI usage polling](#ai-usage-polling) for the settings.

### The network button

The power button cuts your connection: it disables every physical network adapter,
wired **and** wireless. Click it again to bring them back. The dot is green
while connected, red while cut, and amber for the couple of seconds a toggle is
in flight.

Each toggle raises **one UAC prompt**, because disabling an adapter needs
administrator rights and the widget deliberately runs as a normal user rather
than asking you to run the whole thing elevated. Declining the prompt is a
no-op — the network is left exactly as it was.

Virtual adapters are left alone: hypervisor switches (disabling one takes your
VMs and containers offline with it) and VPN tunnel adapters (their client owns
them). Set `NET_SKIP` in `.env` to adjust the exclusions.

If the adapters ever stay down — a crash mid-toggle, a declined restore — this
puts them back from an **Administrator** PowerShell:

```powershell
Get-NetAdapter | Where-Object { -not $_.Virtual } | Enable-NetAdapter -Confirm:$false
netsh wlan set autoconfig enabled=yes interface="Wi-Fi"
```

The second line matters more than it looks. `netsh wlan set autoconfig
enabled=no` is the other common way to cut Wi-Fi, it survives a reboot, and it
stops the interface associating even after the adapter is enabled again — an
adapter that reads *Up* but will not connect. The widget clears it on every
restore, so you only need this if you are recovering by hand.

---


## Pets

The widget keeps pixel pets. They are optional, off until you add one, and they
come in two kinds.

Open the **Pets** card at the bottom of the full view. **+ Add a pet** shows
every species in the catalogue — **25** of them as shipped — as a grid of
thumbnails; pick one, pick a colour if it has several, optionally type a name,
and it drops in from above onto whatever card is underneath. Each pet gets a row
of its own with a **Widget / Screen** switch:

- **Widget** — it lives on the widget. It walks the top edge of a card, hops
  between cards, and stands about on them. Its body reaches up over the card
  above, so a pet crossing the panel will briefly pass in front of a readout.
  That is the trade: the cards are 8px apart and there is nowhere else for it to
  be. The topmost card is the ceiling and nothing stands on it, because there is
  no window left above it to draw a pet in.
- **Screen** — it leaves the widget and roams your desktop, walking and hopping
  wherever it likes and resting just above the taskbar. This opens a second,
  transparent, click-through window spanning **every display you have** — its
  rectangle is the union of all of them, and each screen contributes its own
  floor at the bottom of that screen's work area, so a pet rests on the top edge
  of the taskbar rather than over the clock. The window exists only while at
  least one pet is out there and closes itself when the last one comes home, so
  an empty desktop costs nothing. Add or unplug a monitor and the overlay
  re-measures itself.

The **New pets live in the** switch at the top of the card sets which of the two
a newly added pet starts in. Nothing stops you having some of each.

**Turning them off** is the same control as turning them on: there is no master
switch, only the roster. Remove a pet with the **✕** on its row, or use **Clear**
in the card header to remove every one of them at once. With no pets left the
animation loop parks itself rather than idling — nothing is being drawn and
nothing is being computed — and the desktop overlay window closes. The roster and
the settings are stored in the widget's own settings folder and come back the next
time you start it.

### Handling them

| Gesture | What happens |
|---|---|
| Click a pet | Poke it |
| Drag a pet | Pick it up; let go and it falls, keeping the throw |
| Double-click a pet | Send it across — widget to desktop, or desktop back to the widget |
| Right-click a widget pet | Hop it up one card |
| Scroll over a widget pet | Move it up or down between cards |
| Right-click a desktop pet | Tell it to follow your cursor, or to stop |

Everything a gesture does has a button equivalent in the card, so nothing is
drag-only.

### Settings

The **⋯** button in the card's header opens the tuning, which applies to every
pet at once:

| Control | Range | What it does |
|---|---|---|
| Size · all pets | 16–100 px | Drawn height before the widget's own scale; the default is 26 px |
| Size · this screen | 0.5x–2x | Desktop pets on the monitor the widget is on, only — see below |
| Speed | 0.2x–2.5x | How fast they move |
| Liveliness | 0–100 | How much they move about versus lie down — *lazy*, *balanced*, *hyper* |
| React to the cursor | on/off | Pets notice the pointer and sometimes chase it |
| Dance breaks | on/off | A pet stops where it is and has a shake |
| Contact shadows | on/off | A soft shadow under each pet |
| Reduced motion | on/off | Stops the wandering and keeps the pets still |

Two things are per pet rather than global: the **Widget / Screen** switch, and
what you get by clicking a pet's name in the roster — a **rename** field and a
**size multiplier** from 0.1x to 8x that rides on top of the global size, so one
pet can be made big without dragging everyone else up with it. The slider shows
both the multiplier and the pixel height it works out to.

**Size · this screen** exists because "the same size" is not the same thing on
every monitor. Desktop pets are already held at the same physical size on every
screen, but a monitor at arm's length looks smaller than a laptop panel close
to you, and the widget cannot measure how far away you sit. So each monitor
keeps its own adjustment, remembered per monitor even if you unplug it; **Reset**
forgets this screen's, and **Reset all screens** forgets every one. It does not
touch pets living on the widget, which are not sized against a screen at all.

Pets on the desktop are drawn about **1.7x** larger than the same figure in the
widget, because a sprite sized to stand on a 43px-tall card is barely visible
against a whole screen.

A widget pet's body reaches *up* from its feet, so the size slider running to
100 px is deliberate even though a widget card cannot show a pet that tall: the
ceiling is there for the desktop half of the roster, which has a whole screen
over its head.

Pets are hidden while the widget is collapsed to its mini bar: a tab is a single
card, and with the topmost one reserved as the ceiling there is no ground left
in it. Pets out on the desktop carry on regardless.


---

## Shimeji packs and custom pets

Besides the built-in species, the widget can run **Shimeji-style desktop pets**
that walk along your screen edges, climb walls, fall, and can be dragged and
thrown.

User pets live in your app data folder (`<app data>` below):

| OS | `<app data>` |
|---|---|
| Windows | `%APPDATA%\net-watch-rs` |
| Linux | `$XDG_CONFIG_HOME/net-watch-rs`, else `~/.config/net-watch-rs` |
| macOS | `~/Library/Application Support/net-watch-rs` |

### Install a pack

1. Open **Pets** in the full view and press **Install pack…**.
2. Pick a `.zip` (or a folder) holding a Shimeji pack (`conf/actions.xml`,
   `conf/behaviors.xml`, `img/`) or a Net Watch species folder.
3. The pack is checked and unpacked into `<app data>/shimeji/<pack>/`. It then
   shows up in **+ Add a pet** next to the built-in species.

Remove one with the remove button in the installed-pack list.

Safety limits: unsafe zip paths (`..`, absolute paths, symlinks) are rejected;
a pack may be at most 200 MB unpacked, 5000 files, and images up to
4096 x 4096. Nothing inside a pack is ever executed. Only install packs whose
licence lets you use them — none are bundled.

### Make your own pet

Press **Make your own…** in the Pets card, then:

1. Pick your frames: PNG files, one GIF, or a sprite sheet (set the grid).
2. Choose which actions they are for (walk, sit, sleep, …), name the pet, and
   set speed and size. A live preview is shown.
3. Save. The result is a normal species folder in `<app data>/pets/`:
   `<variant>_<action>_<N>fps.gif` clips plus `icon.png`.

You can also build that folder by hand and copy it into `<app data>/pets/`.


---

## Configuration

Everything is optional. **The widget runs correctly with no configuration at
all.** To change something, put a `.env` file (`KEY=VALUE` lines) in the
**app data folder**, which updates never touch: `%APPDATA%\net-watch-rs` on
Windows, `~/Library/Application Support/net-watch-rs` on macOS,
`~/.config/net-watch-rs` on Linux. Restart the widget after editing it. A
`.env` next to the executable is read too, but an update removes it; when both
set a key, the app data folder wins.
A `.env` value wins over the process environment, which wins over the default.

| Key | Default | What it does |
|---|---|---|
| `CLAUDE_CRED_PATHS` | `~/.claude/.credentials.json` | Where to find the Claude CLI's stored login |
| `CODEX_CRED_PATHS` | `~/.codex/auth.json` | Where to find the Codex CLI's stored login |
| `PING_HOST_1` / `PING_HOST_2` | `1.1.1.1` / `8.8.8.8` | Latency targets |
| `NET_SKIP` | virtual / VPN adapters | Adapters the network button leaves alone |
| `AI_ACCOUNTS_FILE` | `<app data>/accounts.json` | Move the account vault |
| `AI_LOGIN_CMD_CLAUDE` / `AI_LOGIN_CMD_CODEX` | auto-discovered | Command used for in-app sign-in |
| `NET_WATCH_FULLSCREEN_HIDE` | on | `0` keeps the widget visible over full-screen apps |
| `WIDGET_SCALE_PRIMARY` / `WIDGET_SCALE_SECONDARY` | `0.85` / `1.0` | Size multiplier per monitor (read from the process environment) |

Credential keys accept several paths separated by `;`; the copy whose token
expires latest wins. `~` and `%VARIABLES%` are expanded. Where each key is
read: `nw-core` (the `.env` loader), `nw-netprobe`, `nw-credsources`,
`nw-netcut`, `nw-login`, `nw-shelllogic`, `nw-ppi`.

---
## AI usage tracking

If you use the **Claude Code** or **OpenAI Codex** CLI, the widget shows how
much of your plan you have used, with a countdown to each reset.

It works by reading the OAuth token those CLIs already saved when you logged
in. There is no API key to paste, and the widget never sees your password.

**If you have not logged in to either CLI, the widget still works perfectly** —
the AI rows show `setup` and the note line reads *"please run 'claude' and log
in"*. Everything else keeps running. Nothing is polled, so there is no wasted
network traffic and no error spam in the log.

To enable it, log in to whichever CLI you use:

```powershell
claude    # then follow the login prompt
codex     # then follow the login prompt
```

The widget picks the credentials up on its next poll (within 60 seconds for
Codex, 3 minutes for Claude), or immediately if you hit **Refresh**.

### If you run the CLIs inside WSL

The tokens then live in your Linux home, not your Windows profile. Point the
widget at them in `.env`, replacing the distro and username:

```ini
CLAUDE_CRED_PATHS=\\wsl.localhost\Ubuntu\home\youruser\.claude\.credentials.json
CODEX_CRED_PATHS=\\wsl.localhost\Ubuntu\home\youruser\.codex\auth.json
```

### Staying logged in

Tokens are refreshed an hour before they expire, on a timer that runs whether
or not the usage panel is polling. Without that, a token could quietly lapse
during a long stretch with the machine off or the network down, turning a
background refresh into a manual re-login.

If a login does expire, the note line becomes **"login expired — click to sign
in"**. Clicking opens a console running the CLI's own login. The sign-in itself
is a browser round-trip — the widget cannot and does not automate it, and it
never handles your password. The CLIs are looked up on your PATH, in the usual
per-user install folders and, on Windows, inside the default WSL distro. If
yours live somewhere else, set `AI_LOGIN_CMD_CLAUDE` / `AI_LOGIN_CMD_CODEX` in
`.env`.

### "credentials stale" vs "login expired"

These mean different things, and the difference matters when the same account
is stored in more than one place — a Windows profile *and* a WSL home, say.

The widget uses whichever copy expires latest. If the fresh copy becomes
unreadable (the WSL distro is stopped, a share is unmounted), only the old copy
is left, and refreshing from its long-dead token would fail. Rather than report
that as an expired login and send you off to redo a sign-in that was never
broken, copies older than the 16-day refresh-token lifetime are ignored and the
panel says **`credentials stale`** — meaning *the good file is out of reach*,
not *your login died*.

---

## Multiple AI accounts

Coding-assistant CLIs generally hold **one login at a time**. Sign in to a
second Claude account and the first one is gone from `.claude` — not expired,
just overwritten. If you keep a personal plan and a work plan, or two plans on
different rate limits, you cannot see both at once.

The widget keeps its own copy. Every account you register gets its own entry
in a file the widget owns, credential included, so several accounts of the same
vendor sit side by side and every one of them is polled. Signing in to the CLI
again changes what the CLI holds; it does not disturb what the widget already
stored.

The AI card becomes two panes: the account list on the left, with a search box
above it, and the selected account's quota on the right. Accounts are renameable
— `work`, `personal` — because the credential files carry no display name to
borrow, so a fresh import is called `Claude Code`, `Claude Code 2` and so on
until you say otherwise.

### Adding an account

**On first run, nothing.** Whatever the `claude` and `codex` CLIs already have
on disk is imported automatically, once, at the first launch after upgrading —
including copies in a WSL home if `CLAUDE_CRED_PATHS` / `CODEX_CRED_PATHS`
point at them. Duplicates of the same login are folded together rather than
listed twice.

That import happens **once**. The widget records that it ran, so an account you
delete on purpose stays deleted instead of reappearing at the next launch, and
a later CLI login does not quietly overwrite the copy the widget has since
refreshed.

**Afterwards, the `+` button** beside the search box. It opens a searchable list
of every registered provider, with the ones that cannot report usage yet greyed
out and labelled as such. Pick a working provider and the widget opens that
CLI's own sign-in in a console. The sign-in is a browser round-trip belonging to
the vendor — the widget cannot automate it and never handles your password. When
it finishes, the new credential is stored as its own account.

That console is **not** your normal shell. Each sign-in is launched into a
disposable sandbox directory that acts as a fake home: `HOME`, `USERPROFILE`,
`HOMEDRIVE`/`HOMEPATH` and the `XDG_*` directories are all pointed inside it, and
the CLI's own config variable (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`) with them, so
the CLI finds no previous login to reuse and is forced to actually ask. Proxy and
API-key variables — `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`,
`ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN` for Claude, `OPENAI_API_KEY` and
`OPENAI_BASE_URL` for Codex — are unset for that one child process only, because
a CLI that thinks it is already authenticated turns the whole login into a silent
no-op. The sandbox is created under your temp directory, refuses to be created
anywhere near a real home or config directory, and is shredded and deleted the
moment the credential has been copied into the vault. Nothing outside it is
touched, and your own logins are left exactly as they were.

Only one sign-in runs at a time. A second is refused rather than queued — two
consoles waiting for one person is not something to spread across two sandboxes.

The same **sign in** action is offered on an individual account whose login has
genuinely expired, so you re-authenticate just that one and leave the others
alone.

### Read this before adding a second account

**The sandbox fixes the CLI. It cannot fix your browser, and your browser is
what decides which account you end up connected as.**

An OAuth sign-in happens in your normal web browser, which the widget does not
own and has no way to isolate. If you are still signed in to the provider's
website as your first account, the handshake completes as *that* account
immediately, without ever showing you a login form or asking which account you
want. You will think you added the second one. You did not. There is no code
change that fixes this — the credential the CLI hands back is a genuine, correct
credential for the account your browser was already signed in as.

So, **before** you start a second sign-in, do one of these:

- sign out of the provider's website in your browser, or
- open a private / incognito window and sign in to the provider there first, or
- use a separate browser profile for the second account.

Then run the widget's sign-in and complete it in that session.

The widget checks the result rather than trusting it. If the credential that
comes back belongs to an account you already have, the sign-in is **refused** and
nothing is written to the vault — you get the message *"This is the same account
you are already signed in as. Sign out in your browser, or open a
private/incognito window, before signing in with the other email address."*
Re-authenticating an existing account is checked the same way, and a sign-in that
comes back as a *different* account is refused too, with *"That sign-in came back
as a different account, not this one, so nothing was changed."* That second
refusal matters: both providers kill the old refresh token the instant they issue
a new one, so writing the wrong credential into a row would have destroyed the
very account you were trying to repair.

### Which providers work today

Twelve vendors are registered. **Two of them work end to end today: Claude
Code and Codex.** The widget can sign them in, import them, and poll them.

Six more have a usage reader in the code but no way in yet. The widget's
sign-in only knows how to drive the Claude and Codex CLIs, and the startup
import only reads those two. These six are greyed out in the picker and
labelled *sign-in not available yet*, so they cannot be picked into a sign-in
that would only fail. The last four are greyed out, labelled *not wired up
yet*, and never polled.

| Provider | Usage today |
|---|---|
| Claude Code | **Working** — sign-in, import, quota and reset countdown |
| OpenAI Codex / ChatGPT | **Working** — sign-in, import, quota and reset countdown |
| Cursor | Usage reader written; the widget cannot add the account yet |
| GitHub Copilot | Usage reader written; the widget cannot add the account yet |
| Windsurf | Usage reader written; the widget cannot add the account yet |
| Devin | Usage reader written; the widget cannot add the account yet |
| Kimi Code | Usage reader written; the widget cannot add the account yet |
| Cline | Usage reader written; the widget cannot add the account yet |
| Replit | Planned — the usage API is Enterprise/admin-only |
| GLM Coding Plan | Planned — response fields not verified |
| Google Antigravity | Planned — response shape and Windows credential path unknown |
| Railway | Planned — consumption billing, no quota window |

If you only want numbers on the screen, register Claude Code and Codex accounts
and ignore the rest of the list. A planned provider saying *not supported yet*
is the intended behaviour, not a fault to report: the alternative was inventing
a percentage, and a made-up quota is worse than an honest blank.

### When an account shows a problem

Three failures look similar in a small panel and mean completely different
things, so the widget keeps them apart rather than showing one generic warning.

| What it says | What it means | What to do |
|---|---|---|
| `login expired` | The provider rejected the stored credential outright — it is genuinely dead | Sign in again on that account |
| `offline` | The request never reached the provider — no network, DNS failure, a timeout | **Nothing.** Wait, or fix the connection |
| `refresh failed · <code>` | The provider answered, with an error of its own | Usually transient — retry later; the status code is shown so you can look it up |

**`offline` says nothing at all about your login.** It is the state the widget
reports when it could not ask the question, and the credential is untouched
underneath it. Treating that as an expired session — and being sent off to redo
an OAuth sign-in that was never broken — is the exact bug this design exists to
prevent, so an offline account never arms the sign-in click.

A re-login is genuinely needed in one case: the credential is **past the refresh
window**. Both live providers rotate their refresh token every time it is used,
and a stored copy older than roughly **16 days** can no longer be exchanged for
a fresh token no matter what. That one can only be fixed by signing in again.
Everything else is worth waiting out first.

Because those tokens rotate, the widget rewrites the stored credential as they
roll. That is normal — the file changing under you is the refresh working.

### Where the accounts are stored

| | |
|---|---|
| Default | `<app data>/accounts.json` (Windows `%APPDATA%\net-watch-rs`, macOS `~/Library/Application Support/net-watch-rs`, Linux `$XDG_CONFIG_HOME/net-watch-rs` or `~/.config/net-watch-rs`) |
| Override | `AI_ACCOUNTS_FILE` in `.env` |

**This file holds live credentials.** It is created with owner-only permissions,
written atomically, and the permissions are set as the file is created rather
than tightened afterwards, so it is never briefly readable by anyone else. Treat
it like any other secret: do not sync it to a shared folder, do not paste it
into an issue, and delete it if you are handing the machine on.

`%APPDATA%` is the roaming profile, which is deliberate — the file is small, it
is per-user configuration, and a roaming profile ought to bring your account
list with it. Set `AI_ACCOUNTS_FILE` to move it somewhere else, an encrypted
volume for instance. `~` and `%VARIABLES%` are expanded.

It is plain JSON. Deleting it loses nothing but the account list and the names
you gave them; the CLIs' own logins are untouched and can be imported again.

**Deleting an account stays deleted.** Removing a row does two things: it drops
the entry from the vault, and it writes a small record of the removal to a
separate file beside the vault — `accounts.json.forgotten` by default, and it
follows `AI_ACCOUNTS_FILE` if you move the vault. That record is what stops the
CLI import from quietly putting the account straight back the next time it finds
the same credential file on disk. It lives outside the vault on purpose: deleting
or resetting `accounts.json` — an uninstall, a reinstall, a corrupted-vault
recovery — would otherwise un-delete every account you had ever removed. The
record holds no secret, only which provider it was, a fingerprint, the path the
credential was read from, and when you removed it.

The trade-off is stated plainly in the code and worth knowing: a removal is also
matched on the *file path* the credential came from, not only on its contents,
because Claude's fingerprint changes every time its token is refreshed. So if you
later log that same CLI in as a genuinely different account, the import will keep
skipping that file until you allow it back. A removal that was too enthusiastic
costs you one re-import; an account resurrecting itself costs you trust that
delete means delete.

### Troubleshooting accounts

**The same account appears twice, and one copy is wrong.**
This is the classic one: a login exists both in your Windows profile and in a
WSL home, and the older of the two is a leftover. Imports fold identical logins
together, but two genuinely different stored copies are two accounts. Delete the
stale one from the list — nothing else in the vault is affected.

**I signed in, and it added the account I already had.**
This is the browser, not the widget, and it is the single most common way to
lose an afternoon here. Your browser was still signed in to the provider as the
first account, so the OAuth handshake completed as that account without asking.
The widget detects it and refuses the write, so nothing was damaged — but the
second account was never added. Sign out at the provider's website, or use a
private window, and run the sign-in again. See
[Read this before adding a second account](#read-this-before-adding-a-second-account).

**A removed account will not come back when I want it to.**
Removals are durable on purpose — see
[Where the accounts are stored](#where-the-accounts-are-stored). The record of
the removal sits in `accounts.json.forgotten` beside the vault, and the import
keeps skipping that credential until the record is cleared.

**Every account reads `offline` (or `VPN required`) and the network is fine.**
The providers block some regions outright, and the widget will not send a quota
request at all when it cannot confirm the exit IP is outside a blocked one. That
gate is deliberate: no request goes out, so there is nothing to retry and
nothing is wrong with your stored logins. Connect your VPN and hit Refresh. See
also [Troubleshooting](#troubleshooting).

**An account will not import.**
The credential file has to be readable at the moment the widget looks. A stopped
WSL distro or an unmounted share is the usual reason — start it and restart the
widget, and the import is retried.

---

---


---

## What changed in 0.2.1

- Update notification: a desktop notification plus an **Update** card (now in
  compact view too) whenever a new release is out — one click to update.
- Autostart is set up on install and removed on uninstall.
- No console window next to the widget on Windows (CLI commands like
  `net-watch migrate` still print to the terminal you run them from).
- Dragging the widget works again on Windows.
- The lock button turns blue while locked.
- New app icon (Wi-Fi arcs, navy + cyan) on all three OSes.

## What changed in 0.2.0 / migrating from the old Electron app

**What changed**

- The app is one Rust binary, `net-watch`. The Electron + React UI and the
  Python data process (sidecar) were removed. Python and Node are no longer
  needed, and `install.ps1` is gone.
- Windows, macOS and Linux share one codebase (the old app was Windows only).
- Install and update go through Velopack (see [Download](#download)).
- Pet assets moved to `assets/pets`.
- Data folder is now `net-watch-rs` (old: `net-watch-ui`): Windows
  `%APPDATA%\net-watch-rs`, macOS `~/Library/Application Support/net-watch-rs`,
  Linux `$XDG_CONFIG_HOME/net-watch-rs` or `~/.config/net-watch-rs`.
- The old `aiacct` tool is now `net-watch acct <verb>`.

**Your data is kept.** The new app runs side by side with the old one and never
deletes the old data folder.

**Autostart moves.** The old install registers autostart as an `IPBar` /
`NetWatch` value under the Windows `Run` key and an `IPBar Watchdog` scheduled
task, plus the `NET_WATCH_PYTHON` user variable. Run the migration to switch
to the new exe:

```sh
net-watch migrate detect            # what old install was found
net-watch migrate plan              # dry run, changes nothing
net-watch migrate apply --yes       # backs up, applies, writes a rollback file
net-watch migrate rollback FILE     # undo with that rollback file
```

`apply` refuses to run without `--yes`. It stops old Net Watch `electron.exe`
/ `pythonw.exe` processes, removes the old Run values, task and variable,
imports `export-for-rust.json` (pets and the mini-bar AI choice, when the old
widget wrote it) and saves a rollback file under `migration/` in the app data
folder. Deleting the old data folder is listed as *optional* and `apply` never
does it. Code: `rust/crates/nw-migrate`.

**Account CLI.** `net-watch acct <verb>`: `list`, `show`, `add`, `remove`,
`rename`, `import`, `usage`, `providers`, `doctor`, `repair`. It never prints a
credential value. Details: [docs/multi-account-login.md](docs/multi-account-login.md).

**Need the old app?** `git checkout legacy-electron-python` (Windows 10/11,
Python and Node needed to build it).

---

## Building from source

You need a stable Rust toolchain (`rust/rust-toolchain.toml` selects `stable`
with `clippy` and `rustfmt`). The workspace is edition 2024.

```sh
git clone https://github.com/shawnbhs/net-watch-widget.git
cd net-watch-widget/rust
cargo build --release -p nw-app      # produces target/release/net-watch
cargo run --release -p nw-app
cargo test --workspace
```

**Linux** needs X11/Wayland and font development packages, for example on
Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config libx11-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libfontconfig1-dev \
  libfreetype-dev libssl-dev libasound2-dev libvulkan-dev
```

The authoritative list is `.github/workflows/ci.yml`. **macOS** needs Xcode
(Metal shader compiler). **Windows** needs the MSVC build tools.

CI (Windows, Ubuntu, macOS) runs `cargo fmt --check`,
`cargo clippy --workspace --all-targets -- -D warnings` and
`cargo test --workspace`. Packaging scripts live in `packaging/`; releasing is
described in [docs/RELEASE.md](docs/RELEASE.md).

---

## Architecture

Cargo workspace `rust/Cargo.toml`, 42 crates under `rust/crates`. The only
binary is `net-watch` (crate `nw-app`).

| Role | Crates |
|---|---|
| Binary and host | `nw-app` (GPUI shell, CLI routing), `nw-host` (headless engine host), `nw-bus` (in-process bus replacing the old sidecar pipe), `nw-ui-state` (the one state object screens read) |
| Screens | `nw-screen-mini`, `nw-screen-compact`, `nw-screen-full`, `nw-screen-ai`, `nw-screen-accounts`, `nw-screen-chrome`, `nw-screen-pets` |
| UI toolkit and logic | `nw-ui-kit` (glass design system on GPUI), `nw-uilogic`, `nw-shelllogic`, `nw-ppi` (per-monitor physical pixel density) |
| Window and OS | `nw-winctl` (window control), `nw-winshell` (autostart, notifications), `nw-netcut` (network kill-switch), `nw-hw` (CPU/RAM/GPU) |
| Network engine | `nw-engine-net`, `nw-netprobe`, `nw-lookup`, `nw-geo`, `nw-transport` (AI-only HTTPS boundary) |
| AI engine | `nw-engine-ai`, `nw-providers`, `nw-policy`, `nw-credsources`, `nw-login`, `nw-billing` |
| Accounts and secrets | `nw-vault`, `nw-secrets`, `nw-acct` (`net-watch acct`) |
| Pets | `nw-pets-engine`, `nw-shimeji`, `nw-shimeji-expr`, `nw-petmaker`, `nw-petgen` |
| Shared, update, migrate | `nw-core` (config and shared contracts), `nw-updater` (Velopack), `nw-migrate` (`net-watch migrate`) |

Each crate's `//!` doc in `src/lib.rs` states its purpose.

---

## Privacy and security

- **No telemetry.** Nothing about you is sent anywhere except the public API
  requests listed below, all of which you can see in the source.
- **Iranian IP means no vendor requests.** The AI geo gate (`nw-geo`) fails
  closed: if the exit IP is in an Iranian range or cannot be verified, no AI
  vendor request is sent (the UI shows `VPN required`). Connect your VPN and
  press Refresh. Changing the DNS closes the gate until the route is checked
  again, and AI host names are never looked up with the system DNS.
- **No secrets in this repo.** `.env` is git-ignored, and the widget has no API key of its own.
- **Secrets at rest** are sealed (`nw-secrets`): Windows DPAPI, or a key held in the macOS Keychain / Linux Secret Service.
- **Update checks** read the GitHub Releases feed only.
- **Tokens are never logged, copied, or transmitted anywhere except the
  provider's own token endpoint** — `platform.claude.com` and
  `auth.openai.com`. The log records IP changes only.
- **Outbound requests**, in full: `myip.wtf` and `ipwho.is` (public IP),
  `ip-api.com` and `ipinfo.io` (ISP/ASN enrichment), `api.runflare.com`
  (second-opinion IP), `cloudflare.com/cdn-cgi/trace` (independent country
  check), `1.1.1.1` / `1.0.0.1` (address lookup for the AI hosts), and the AI
  usage endpoints when a CLI is logged in.
- Two enrichment endpoints are plain HTTP because their free tier offers no
  HTTPS. They receive only a public IP address — never a credential — and
  their answers feed display fields only.
- CI runs `cargo audit`, `cargo deny` and a full-history `gitleaks` scan.

---

## Troubleshooting

**Windows warns about an unknown publisher.** Expected for unsigned builds:
**More info -> Run anyway**.

**macOS says the app cannot be opened.** Right-click it, choose **Open**.

**Linux: not on top, or clicks do not pass through.** You are on Wayland. Use an
X11 session, or accept the limits.

**AI rows say `setup`.** Expected before you log in to the Claude or Codex CLI.
See [AI usage tracking](#ai-usage-tracking).

**AI rows say `err`.** A real failure. Check the log; an expired refresh token is
the usual cause — log in to the CLI again.

**The mini bar or compact view shows no AI usage.** Press the round **+**, tick
the AIs you want, then **Save**.

**AI rows say `VPN required`.** The AI providers block some regions, so the
widget refuses to send a request when it cannot confirm the exit IP is outside
a blocked one. Connect your VPN and hit Refresh.

**Ping shows nothing.** Some networks block ICMP. Point `PING_HOST_1` at your
own gateway instead.

---
---

## License

MIT — see [LICENSE](LICENSE).
