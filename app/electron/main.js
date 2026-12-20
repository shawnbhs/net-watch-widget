// Electron shell for the Net Watch widget.
//
// Two things here are not obvious and are both load-bearing.
//
// 1. `backdrop-filter` cannot frost the desktop. It blurs what is behind an
//    element *within the page*, and a transparent window has nothing there.
//    Probed directly: a card with blur(18px) over the desktop left the pixels
//    behind it perfectly sharp. Real frost comes from DWM, which Electron
//    exposes as setBackgroundMaterial('acrylic').
//
// 2. DWM applies that material to the whole window rectangle and will not clip
//    it to a region. So a single window cannot be "frosted cards floating over
//    nothing" -- it is a frosted rectangle, always. The way to get floating
//    cards is one acrylic window per card, sitting behind a fully transparent
//    window that draws the content. The gaps between cards are then genuinely
//    empty, because no window spans them.
//
// The renderer measures its own cards and reports their rectangles; `syncPanes`
// keeps one acrylic window under each.

const { app, BrowserWindow, ipcMain, screen, shell, powerMonitor } = require('electron')
const { spawn } = require('node:child_process')
const path = require('node:path')
const fs = require('node:fs')
const pets = require('./pets')
const { createDayLog } = require('./daylog')
const fsgate = require('./fsgate')
const { createBilling, billingAccount } = require('./billing')
const rustbridge = require('./rustbridge')

// Electron -> Rust migration: latest Windows installer of the Rust build.
const RUST_INSTALLER_URL = 'https://github.com/shawnbhs/net-watch-widget/releases/latest/download/NetWatch-win-Setup.exe'
const RUST_EXPORT_FILE = path.join(app.getPath('appData'), 'net-watch-ui', 'export-for-rust.json')

const ROOT = path.join(__dirname, '..', '..')
const DEV = process.argv.includes('--dev')

// --trace timestamps the two events that race during a mode switch: the pane
// batch and the window resize. Their order and spacing is the difference
// between a clean swap and a tenth of a second of frost in the wrong place, and
// it is not visible from a screenshot.
const T0 = Date.now()
const TRACE = process.argv.includes('--trace')
const fakeIpAfter = Number(process.argv.find((a) => a.startsWith('--fake-ip='))?.slice(10) || 0)
let netSeen = 0
const trace = (...a) => { if (TRACE) console.error(`[t+${Date.now() - T0}ms]`, ...a) }

// One day of diagnostics on disk, cut every morning (see daylog.js). Every
// console.error in this process already names what went wrong, so the log is
// fed by mirroring it rather than by a second set of calls that could drift.
const dayLog = createDayLog({ dir: path.join(app.getPath('userData'), 'logs') })
const consoleError = console.error.bind(console)
console.error = (...a) => { consoleError(...a); dayLog.write(...a) }

let win = null
let sidecar = null
/**
 * Pool of acrylic backing windows, matched to cards by position.
 *
 * A pool rather than a map keyed on card id, because creating a BrowserWindow
 * is slow enough to be seen: switching to full mode needs three more panes, and
 * building them on the spot put the frost about a tenth of a second behind the
 * content. The panes are anonymous rectangles -- nothing is ever drawn in one --
 * so any pane can back any card, and a mode switch becomes setBounds plus
 * show/hide on windows that already exist.
 */
const pool = []

// ── the transparent content window ────────────────────────────────────────────

function createWindow() {
  const saved = readSaved()
  tabbed = Boolean(saved?.tab)
  tabEdge = EDGES.includes(saved?.edge) ? saved.edge : 'top'
  tabAlong = ALONGS.includes(saved?.along) ? saved.along : 'end'
  freePos = saved ? clampToScreen(saved, FULL_SIZE) : defaultFree(FULL_SIZE)
  home = validHome(saved?.home)
  if (home) {
    if (findDisplay(home)) freePos = clampToScreen({ x: home.x, y: home.y }, FULL_SIZE)
    else displaced = true
  }
  tabSize = saved?.tabW && saved?.tabH
    ? { width: saved.tabW, height: saved.tabH }
    : null
  scale = Number(saved?.scale) || 1

  // Both sizes are first guesses; the renderer resizes to its measured content
  // as soon as it has laid out. The tab's has to be close, though, because it
  // is positioned from its own size -- a wrong guess lands it visibly off its
  // corner for the frame before the first measurement arrives. The last real
  // size is remembered for exactly that frame; the fallbacks are only ever used
  // by a profile that has never been collapsed.
  const guess = tabSize
    ?? (HORIZONTAL_EDGES.includes(tabEdge)
      ? { width: 330, height: 62 }
      : { width: 66, height: 300 })
  const start = tabbed
    ? tabBounds(guess.width, guess.height, freePos)
    : { ...FULL_SIZE, ...freePos }

  win = new BrowserWindow({
    // Positioned in the constructor rather than moved after creation: a
    // transparent frameless window has no title bar to hide the hop, so a
    // create-then-setPosition shows the widget at the screen centre for a frame
    // before it lands where the user left it.
    ...start,
    frame: false,
    transparent: true,
    hasShadow: false,
    resizable: false,
    maximizable: false,
    // No taskbar button (skipTaskbar), so a minimised widget has no way back:
    // it sits at -32000,-32000 until the process is killed.
    minimizable: false,
    fullscreenable: false,
    skipTaskbar: true,
    alwaysOnTop: true,
    backgroundColor: '#00000000',
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      // The renderer has to come up already in the right mode rather than
      // switch into it a frame later. It sizes the window from its own layout,
      // so a full-width first paint at the tab's position is a bar straight
      // across the top of the screen. The edge goes across whether the widget
      // starts collapsed or not, because it decides the tab's shape the moment
      // it is collapsed by hand.
      additionalArguments: [
        `--nw-edge=${tabEdge}`,
        `--nw-scale=${scale}`,
        ...(tabbed ? ['--nw-tab'] : []),
      ],
    },
  })

  // 'screen-saver' is the level that stays above a maximised window. Plain
  // alwaysOnTop sits below one, which for a status widget means invisible
  // exactly when you are working.
  win.setAlwaysOnTop(true, 'screen-saver')
  win.setVisibleOnAllWorkspaces(true)

  win.loadFile(path.join(__dirname, '..', 'dist', 'index.html'))
  // The overlay goes with it. It is a window of its own, so leaving it open
  // would both keep `window-all-closed` from firing and leave pets wandering a
  // desktop whose widget no longer exists.
  win.on('closed', () => {
    win = null
    // These outlive the window they were started for: a recreate would find a
    // timer still holding a reference to the dead one, and a second drag would
    // be racing the first window's leftovers.
    clearTimeout(moveCoalesce)
    moveCoalesce = null
    clearTimeout(moveIdle)
    moveIdle = null
    moving = false
    // Forgotten so the next window re-announces its display on first load
    // instead of matching the id the dead one happened to end on.
    lastDisplayId = null
    destroyPanes()
    pets.closeOverlay()
  })

  win.on('move', onWindowMove)
  // Show-desktop (Win+D) and friends minimise it anyway; put it straight back.
  win.on('minimize', () => setTimeout(() => {
    if (!win || win.isDestroyed()) return
    console.error('[window] minimised (Show desktop?) -- restored')
    win.restore()
    if (!fsHidden) win.showInactive()
  }, 300))
  // The first report, for a page that has not moved yet: without it the
  // renderer has nothing but `window.screen` until the widget is first dragged.
  win.webContents.on('did-finish-load', () => { checkDisplay(); replayToRenderer(); announceWidget() })
  win.webContents.on('render-process-gone', (_e, d) =>
    console.error('[renderer] gone', d?.reason, d?.exitCode))

  win.webContents.on('did-fail-load', (_e, code, desc, url) =>
    console.error('[load failed]', code, desc, url))
  // Electron 37 replaced this event's `(event, level, message, line, source)`
  // arguments with a single ConsoleMessageEvent carrying `.message`. Read
  // positionally and every renderer log -- including an uncaught error, which
  // is the one that matters -- arrives here as the literal word `undefined`.
  // Both shapes are accepted so the log survives an Electron downgrade too.
  win.webContents.on('console-message', (e, _lvl, msg) =>
    console.error('[renderer]', msg ?? e?.message ?? e))

  // Diagnostic: dump the rendered page so a layout problem can be told apart
  // from a compositing one. The page is transparent and its text is white, so
  // a raw capture is white-on-nothing and unreadable; an opaque backdrop is
  // injected for the shot and removed again immediately.
  if (process.argv.includes('--shot')) {
    setTimeout(async () => {
      // capturePage keeps the page's alpha on a transparent window, so a raw
      // dump is white-on-nothing and unreadable. Compositing the bitmap over an
      // opaque colour here is the only way to see the layout without changing
      // what is being tested.
      // --click=<text> presses a real control before the capture. Clicking the
      // control rather than synthesising an event on the root matters: React
      // delegates from #root, which has no fiber of its own, so an event
      // dispatched there reaches no handler at all.
      const click = process.argv.includes('--compact')
        ? 'Compact view'
        : process.argv.includes('--mini')
          ? 'Mini bar'
          : (process.argv.find((a) => a.startsWith('--click='))?.slice(8) ?? '')
      // Comma-separated, and pressed in order, because some states are simply
      // not one click deep: adding a pet is "Add a pet" and then a species, and
      // a diagnostic that could only reach the first of those could never
      // photograph a pet at all.
      const wait = Number(process.argv.find((a) => a.startsWith('--wait='))?.slice(7) || 700)
      for (const step of click.split(',').filter(Boolean)) {
        await win.webContents.executeJavaScript(
          `(() => { const t = ${JSON.stringify(step)};`
          + ' const el = document.querySelector(`[aria-label="${t}"],[title^="${t}"]`)'
          + '   || [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === t);'
          + ' if (!el) return false;'
          // --dblclick reaches the controls that answer to one, which .click()
          // cannot synthesise: the resize grip's reset is the only way to test
          // that path without a hand on the mouse.
          + (process.argv.includes('--dblclick')
            ? ' el.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));'
            : ' el.click();')
          + ' return true })()')
        await new Promise((r) => setTimeout(r, wait))
      }
      // --flat forces the in-motion card background on, so the resting and
      // moving looks can be compared without a drag (and while the workstation
      // is locked, where a screen capture returns only the lock screen).
      if (process.argv.includes('--flat')) {
        await win.webContents.executeJavaScript(
          "document.querySelector('[data-flat]').setAttribute('data-flat','true')")
        await new Promise((r) => setTimeout(r, 260))
      }
      const img = await win.webContents.capturePage()
      const { width, height } = img.getSize()
      const px = img.toBitmap()          // BGRA, premultiplied
      const bg = [0x42, 0x34, 0x2b]      // #2b3442 as BGR
      for (let i = 0; i < px.length; i += 4) {
        const a = px[i + 3] / 255
        for (let c = 0; c < 3; c++) px[i + c] = Math.round(px[i + c] + bg[c] * (1 - a))
        px[i + 3] = 255
      }
      const flat = require('electron').nativeImage.createFromBitmap(px, { width, height })
      fs.writeFileSync(path.join(ROOT, 'page.png'), flat.toPNG())
      console.error('[shot] page.png', win.getBounds())
    }, 9000)
  }
  // Diagnostic: print each card's DOM rect next to the bounds of the acrylic
  // window behind it, so a drifting pane is visible without a screenshot.
  const pc = process.argv.find((a) => a.startsWith('--panecheck'))
  if (pc) {
    setTimeout(async () => {
      const dom = await win.webContents.executeJavaScript(
        "Array.from(document.querySelectorAll('[data-card]')).map("
        + "e=>{const r=e.getBoundingClientRect();"
        + "return {id:e.dataset.card,x:Math.round(r.left),y:Math.round(r.top),"
        + "w:Math.round(r.width),h:Math.round(r.height),"
        + "alert:e.dataset.alert==='true'}})")
      const o = win.getBounds()
      for (const d of dom) {
        const pane = pool[dom.indexOf(d)]
        const b = pane && !pane.isDestroyed() ? pane.getBounds() : null
        const want = { x: o.x + d.x, y: o.y + d.y, width: d.w, height: d.h }
        const ok = b && b.x === want.x && b.y === want.y
          && b.width === want.width && b.height === want.height
        // The rect as reported, unrounded, is the third number that matters: a
        // mismatch is either the page measuring something else or the rounding
        // on the way to a window, and only this tells the two apart.
        const sent = lastRects[dom.indexOf(d)]
        console.error(`[pane] ${ok ? 'OK  ' : 'DRIFT'} ${d.id.padEnd(6)}`
          + ` want ${want.x},${want.y} ${want.width}x${want.height}`
          + ` got ${b ? `${b.x},${b.y} ${b.width}x${b.height}` : 'none'}`
          + (ok ? '' : ` sent ${sent ? `${sent.id} ${sent.w.toFixed(2)}x${sent.h.toFixed(2)}` : 'none'}`))
      }
      const shown = pool.filter((p) => p && !p.isDestroyed() && p.isVisible()).length
      const flagged = dom.filter((d) => d.alert).map((d) => d.id)
      console.error(`[pane] ${dom.length} cards, ${shown} shown, ${pool.length} pooled`
        + `, flagged: ${flagged.length ? flagged.join(',') : 'none'}`)
    }, Number(pc.split('=')[1] || 10000))
  }
  const at = process.argv.find((a) => a.startsWith('--toggle-at='))
  if (at) {
    for (const ms of at.split('=')[1].split(',').map(Number)) {
      setTimeout(() => {
        trace('toggle click')
        win.webContents.executeJavaScript(
          "document.querySelector('[aria-label=\"Compact view\"],"
          + "[aria-label=\"Full view\"]').click()")
      }, ms)
    }
  }
  // Diagnostic: press, drag and release the tab the way a hand would, so the
  // snap to a side can be watched without one. Unlike --dragtest below, this
  // goes through the renderer's own handlers, which is the half that decides
  // whether a gesture was a drag or a click.
  //
  // Two details make it move rather than merely look like it should.
  //
  // `globalX/globalY` are not optional. A drag is reported as a delta between
  // screen positions, so a synthesised event without them reports every move as
  // zero pixels, never crosses the slop threshold, and the tab sits perfectly
  // still while the log insists twelve moves were sent.
  //
  // And the walk is driven in screen space, with the window-relative coordinate
  // derived from it each step. The window chases the pointer, so a fixed local
  // coordinate means something different every frame -- and one outside the
  // window is simply dropped, which a step longer than half a 66px-wide tab
  // manages on its own.
  const tabDrag = process.argv.find((a) => a.startsWith('--tabdrag='))
  if (tabDrag) {
    const STEP = 14
    const [dx, dy = 0, at = 9000] = tabDrag.split('=')[1].split(',').map(Number)
    setTimeout(async () => {
      const press = (type, x, y, gx, gy) => win.webContents.sendInputEvent({
        type, x, y, globalX: gx, globalY: gy, button: 'left', clickCount: 1,
      })
      // --drag-on=<label> grabs a named control instead of the tab itself, for
      // the gestures that are not "move the window": the resize grip in
      // particular, which cannot be exercised any other way.
      const onLabel = process.argv.find((a) => a.startsWith('--drag-on='))?.slice(10)
      if (onLabel) {
        const at = await win.webContents.executeJavaScript(
          `(() => { const t = ${JSON.stringify(onLabel)};`
          + ' const el = document.querySelector(`[aria-label="${t}"],[title^="${t}"]`);'
          + ' if (!el) return null; const r = el.getBoundingClientRect();'
          + ' return { x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) } })()')
        if (!at) { console.error('[tabdrag] no element', onLabel); return }
        const o = win.getBounds()
        let gx = o.x + at.x
        let gy = o.y + at.y
        const steps = Math.max(1, Math.ceil(Math.max(Math.abs(dx), Math.abs(dy)) / STEP))
        // Clamped for the same reason as the tab walk below, and even more
        // sharply here: the grip is *at* the corner, so the very first step
        // outward is already outside the window, and a dropped event means the
        // widget never grows, which keeps the pointer outside. One step in and
        // the gesture is dead.
        const local = () => {
          const c = win.getBounds()
          const clamp = (v, hi) => Math.max(2, Math.min(v, hi - 2))
          return [clamp(gx - c.x, c.width), clamp(gy - c.y, c.height)]
        }
        press('mouseDown', at.x, at.y, gx, gy)
        for (let i = 0; i < steps; i++) {
          gx += Math.round(dx / steps)
          gy += Math.round(dy / steps)
          press('mouseMove', ...local(), gx, gy)
          await new Promise((r) => setTimeout(r, 16))
        }
        press('mouseUp', ...local(), gx, gy)
        setTimeout(() => console.error('[tabdrag]', 'grip', JSON.stringify(win.getBounds())), 500)
        return
      }
      const b = win.getBounds()
      const steps = Math.max(1, Math.ceil(Math.max(Math.abs(dx), Math.abs(dy)) / STEP))
      const sx = Math.round(dx / steps)
      const sy = Math.round(dy / steps)
      let gx = b.x + Math.round(b.width / 2)
      let gy = b.y + Math.round(b.height / 2)
      // The window-relative coordinate is clamped inside the window, and that
      // is not a cosmetic detail. Chromium drops a synthesised event whose
      // local coordinate falls outside the window, and the window chases the
      // pointer one IPC hop late, so the two drift apart -- fatally fast on an
      // 82px-wide column, where there is only half a tab of slack. Clamping
      // costs nothing, because the drag delta is read from the *global*
      // coordinates: the local pair only has to be somewhere the event will be
      // delivered.
      const local = () => {
        const c = win.getBounds()
        const clamp = (v, hi) => Math.max(4, Math.min(v, hi - 4))
        return [clamp(gx - c.x, c.width), clamp(gy - c.y, c.height)]
      }
      press('mouseDown', ...local(), gx, gy)
      for (let i = 0; i < steps; i++) {
        gx += sx
        gy += sy
        press('mouseMove', ...local(), gx, gy)
        await new Promise((r) => setTimeout(r, 16))
      }
      press('mouseUp', ...local(), gx, gy)
      // Long enough to cover a change of edge, which lands only after the page
      // has relaid itself out and reported a new size.
      setTimeout(() => console.error('[tabdrag]', `${tabEdge}:${tabAlong}`, win.getBounds()), 900)
    }, at)
  }
  // Diagnostic: walk the window the way a drag does, so the panes can be
  // watched for lag without a human holding the mouse.
  const drag = process.argv.find((a) => a.startsWith('--dragtest='))
  if (drag) {
    const [stepMs, dx, steps] = drag.split('=')[1].split(',').map(Number)
    setTimeout(() => {
      let n = 0
      const id = setInterval(() => {
        if (!win || win.isDestroyed() || n++ >= steps) { clearInterval(id); return }
        const b = win.getBounds()
        win.setPosition(b.x - dx, b.y)
      }, stepMs)
    }, 9000)
  }
  if (DEV) win.webContents.openDevTools({ mode: 'detach' })
}

// ── acrylic backing windows ───────────────────────────────────────────────────

function makePane() {
  const pane = new BrowserWindow({
    width: 10,
    height: 10,
    show: false,
    frame: false,
    transparent: true,
    hasShadow: false,
    resizable: false,
    focusable: false,
    skipTaskbar: true,
    alwaysOnTop: true,
    acceptFirstMouse: false,
    backgroundColor: '#00000000',
    webPreferences: { offscreen: false },
  })
  pane.setAlwaysOnTop(true, 'screen-saver')
  pane.setIgnoreMouseEvents(true)
  stylePane(pane)
  // Nothing is ever drawn in a pane. Its entire job is to be a rectangle that
  // DWM frosts; the content window above it draws the border and the text.
  pane.loadURL('data:text/html,<style>html,body{margin:0;background:transparent}</style>')
  try {
    pane.setBackgroundMaterial('acrylic')
  } catch {
    // Pre-22H1 Windows, or transparency effects switched off. The card then
    // reads as a plain translucent panel, which is a reasonable degradation.
  }
  return pane
}

/**
 * @param {{id: string, x: number, y: number, w: number, h: number, r: number}[]} rects
 * Rectangles are CSS pixels relative to the content window's client area.
 */
/**
 * Card rectangles as last measured, in window-relative CSS pixels.
 *
 * Kept because the panes have to be repositioned on events the renderer knows
 * nothing about. Dragging the widget changes where the window is but not where
 * a card sits inside it, so the renderer has no new measurement to report -- and
 * without these the frost would stay behind on the desktop while the cards walk
 * away from it.
 */
let lastRects = []

/**
 * Is this rectangle something a window can actually be put at?
 *
 * Shrink the widget far enough and a card's measured rect rounds to zero, and
 * while a layout is collapsing it can arrive negative for a frame. Neither is a
 * size a window can have: the OS either refuses the call or substitutes a size
 * of its own choosing, and what is left on the desktop is a frosted slab at a
 * place no card occupies. A rectangle the frost cannot honour exactly is better
 * not drawn at all, so those rows are dropped rather than clamped into
 * something that looks deliberate.
 */
function usableRect(r) {
  return !!r && Math.round(r.w) >= 1 && Math.round(r.h) >= 1
}

/** Absolute bounds for one card rectangle, given the window's current origin. */
function paneBounds(origin, sf, r) {
  // Electron's setBounds takes DIPs, and the renderer measured in CSS px -- the
  // same unit -- so no scale conversion belongs here. sf is used only to round
  // to whole device pixels, which stops a card's frost from shimmering by a
  // pixel as the window moves on a fractional-scale display.
  const snap = (v) => Math.round(v * sf) / sf
  return {
    x: Math.round(origin.x + snap(r.x)),
    y: Math.round(origin.y + snap(r.y)),
    // Every caller filters through `usableRect` first, so this floor is a
    // backstop against a future one that forgets -- not a minimum size for the
    // widget. A zero-width window is not a thing the OS will make; a small
    // widget is.
    // Snapped through the same device-pixel grid as x and y above. Rounding the
    // edges on one grid and the extent on another lets a card's right edge land
    // a pixel off its neighbour's left one, and which way it lands changes with
    // the scale factor -- so the seam between two cards moves when the widget
    // crosses between a 1.5x and a 1.0x panel.
    width: Math.max(1, Math.round(snap(r.w))),
    height: Math.max(1, Math.round(snap(r.h))),
  }
}

/** Re-place every visible pane against the window's current position. */
function repositionPanes() {
  if (!win || win.isDestroyed() || !lastRects.length) return
  const origin = win.getBounds()
  const sf = screen.getDisplayMatching(origin).scaleFactor || 1
  for (let i = 0; i < lastRects.length; i++) {
    const pane = pool[i]
    if (!pane || pane.isDestroyed() || !pane.isVisible()) continue
    pane.setBounds(paneBounds(origin, sf, lastRects[i]))
  }
}

/**
 * Hand a pane's window handle to the sidecar, which gives it its frost and its
 * rounded corners. See `style_pane` in sidecar.py for why neither can be done
 * from here: Electron's own acrylic goes flat on an inactive window, and it has
 * no binding for the only call that rounds a window's backdrop.
 *
 * Queued until the sidecar has announced itself, because the first panes are
 * created within a second of launch and can easily beat it.
 */
const styleQueue = []
let sidecarReady = false

function stylePane(w) {
  let hwnd = 0
  try {
    const buf = w.getNativeWindowHandle()
    hwnd = buf.length >= 8 ? Number(buf.readBigUInt64LE(0)) : buf.readUInt32LE(0)
  } catch {
    return
  }
  if (!hwnd) return
  if (sidecarReady) toSidecar({ cmd: 'style_pane', hwnd })
  else styleQueue.push(hwnd)
}

function flushStyleQueue() {
  sidecarReady = true
  while (styleQueue.length) toSidecar({ cmd: 'style_pane', hwnd: styleQueue.shift() })
}

function syncPanes(rects) {
  if (!win || win.isDestroyed()) return
  // While the frost is suspended the cards paint their own background and the
  // acrylic windows stay off. A batch can still arrive after the switch -- a
  // rAF measured before it, or a resize settling afterwards -- and it must not
  // quietly bring them back.
  if (panesSuspended) { lastRects = []; return }
  if (fsHidden) { lastRects = rects.filter(Boolean); return }
  const origin = win.getBounds()
  const sf = screen.getDisplayMatching(origin).scaleFactor || 1
  // Filtered once, here, so that pane N is always rectangle N: `repositionPanes`
  // pairs the two by index, and dropping a row later in the loop would silently
  // shift every pane after it onto the wrong card.
  const usable = rects.filter(usableRect)
  lastRects = usable

  usable.forEach((r, i) => {
    let pane = pool[i]
    if (!pane || pane.isDestroyed()) {
      pane = makePane()
      pool[i] = pane
    }
    pane.setBounds(paneBounds(origin, sf, r))
    if (!pane.isVisible()) pane.showInactive()
  })

  // Surplus panes are hidden, not destroyed: the next switch back will want
  // them, and rebuilding a window is the slow part.
  for (let i = usable.length; i < pool.length; i++) {
    const pane = pool[i]
    if (pane && !pane.isDestroyed() && pane.isVisible()) pane.hide()
  }

  // Every showInactive above can land a pane on top of the content window, so
  // the content is raised once after the whole batch rather than per pane.
  if (!win.isDestroyed()) win.moveTop()
}

/**
 * Hide every pane at once.
 *
 * Called the instant the mode changes, before React has re-rendered. A pane is
 * an OS window, so moving one lands roughly a tenth of a second after the page
 * repaints -- long enough that the old frost is still sitting in the old place
 * while the new layout is already drawn, which reads as the widget breaking.
 * Hiding first trades that for a brief moment with no frost, which reads as the
 * frost catching up.
 */
/**
 * While the window is moving, show no frost at all.
 *
 * The panes do follow now -- repositioning all ten costs about 4ms, so the main
 * process keeps up easily. What cannot keep up is DWM: an acrylic window has to
 * re-sample the desktop behind its new position, and it does that on its own
 * schedule, several frames late. The visible result during a drag is a frosted
 * rectangle trailing well behind the card it belongs to.
 *
 * So the frost is hidden for the duration of the move and the renderer is told
 * to paint a flat panel behind each card instead. The card keeps a solid
 * background the whole way -- it just stops being see-through until the widget
 * is put down, at which point the panes are placed correctly and revealed.
 */
let moving = false
let moveIdle = null
/**
 * True while a hand is actually dragging the widget, as opposed to the window
 * being placed by code.
 *
 * The distinction is the whole point of the flag. Hiding the frost costs 140ms
 * of flat, see-through card, which is worth paying against a *continuous* drag
 * -- DWM re-samples the desktop several frames after a move, so a visible pane
 * trails the card the entire way across the screen. Against a single jump it is
 * a bad trade: docking the tab, or a resize that re-places it, is over in a
 * frame, and blinking the glass off for it is far more noticeable than the
 * frost being one frame late. So a programmatic move just takes the panes with
 * it.
 */
let dragging = false

/**
 * The display the widget was last seen on.
 *
 * Moving a window between two monitors of the *same* scale factor changes
 * nothing the page can observe: its CSS size is identical, so no resize event
 * fires. `useScaleLimit` listens for exactly that event and nothing else, so
 * it would go on enforcing the ceiling it worked out for the monitor the
 * widget has just left -- 3.09x, say, computed on a 2560x1440 screen, still
 * being offered after the widget is dragged onto a 1600x900 one. Where the two
 * monitors differ in scale factor the page does see a resize, which is why
 * this held together for as long as it did.
 */
let lastDisplayId = null

function checkDisplay() {
  if (!win || win.isDestroyed()) return
  const b = win.getBounds()
  // The window's centre, not its origin: a widget straddling a seam belongs to
  // whichever screen most of it is on, which is also the screen its own
  // `window.screen` will report.
  const d = screen.getDisplayNearestPoint({
    x: b.x + Math.round(b.width / 2),
    y: b.y + Math.round(b.height / 2),
  })
  if (d.id === lastDisplayId) return
  lastDisplayId = d.id
  trace('display', d.id, JSON.stringify(d.workArea))
  // The work area travels with the message rather than being left for the page
  // to look up. `window.screen` is the obvious source and it is not a reliable
  // one: measured here, moving the widget from a 2560x1440 monitor onto a
  // 1600x900 one left `screen.availHeight` still reporting 1392, so the widget
  // went on believing it could grow to a size that screen cannot show. The
  // main process is asking the OS directly and has no such lag.
  win.webContents.send('display', {
    id: d.id,
    width: d.workArea.width,
    height: d.workArea.height,
  })
  // The overlay is a separate window spanning every display, and pets.js only
  // recomputes its geometry on display-metrics-changed / added / removed. None
  // of those fire when the widget merely walks onto another monitor, even
  // though that is exactly when the pets' floor and the overlay's device scale
  // change -- which is why they stopped appearing after a trip across the
  // seam. Push it again from here, through the public accessors only.
  //
  // The payload only: the geometry is pets.js's to own, and re-asserting it
  // from here actively broke the desktop span. `overlayBounds()` with no
  // argument describes the frame the window *currently has*, so this handed
  // back whatever rectangle Windows had last clamped the overlay to -- it could
  // never restore the full-desktop union, only re-confirm the loss of it. Worse,
  // a setBounds issued while the widget is crossing a DPI seam is re-read in
  // the scale of whichever monitor the overlay is associated with at that
  // instant, so the same numbers denote a different rectangle going in than
  // coming out, and the overlay shrank a little on every crossing. Measured:
  // the window held 100% of the device desktop until a re-ask of its own live
  // bounds cut it to 63%.
  const overlay = pets.overlayWindow()
  if (overlay) overlay.webContents.send('bounds', pets.overlayBounds())
}

/**
 * Coalescing timer for a burst of move events, and how long it holds them.
 *
 * Windows emits `move` far faster than a frame during a drag, and faster still
 * in the moment a window crosses between two panels of different DPI. The work
 * this handler used to do on every single one of them -- stringify the bounds
 * for a trace that is usually off, read the bounds again, match a display, and
 * then one native `setBounds` per pane -- is several native round trips per
 * event, and at the DPI change it is what turned a drag between the two
 * monitors into a stall. Nothing downstream of it needs to see every event:
 * the display can only change once per crossing and the panes are hidden for
 * the whole drag anyway, so one pass per frame is as much as the answer can
 * change. Only the frost hiding stays on the raw event, below.
 *
 * `null` when no pass is pending, which is also what makes this leading-edge:
 * the first event of a burst schedules the pass, the rest ride on it.
 */
let moveCoalesce = null
const MOVE_COALESCE_MS = 16

function flushMove() {
  moveCoalesce = null
  if (!win || win.isDestroyed()) return
  // Guarded rather than left to `trace`: the argument is a JSON.stringify of a
  // fresh native getBounds, and it was being paid on every move event of every
  // drag whether or not --trace was passed.
  if (TRACE) trace('move', JSON.stringify(win.getBounds()))
  checkDisplay()
  // While a hand is dragging, the panes are hidden and get placed once at
  // drag-end by `syncPanes`; moving them under the hand is work nobody sees.
  if (!dragging) repositionPanes()
}

function onWindowMove() {
  if (!win || win.isDestroyed()) return
  // The one thing that cannot wait for the coalescing window. A pane left
  // visible for even a frame of the drag is the trailing frosted rectangle the
  // whole hide-while-moving mechanism exists to prevent, so it is hidden on the
  // first raw event; it is idempotent after that because of the `moving` flag.
  if (dragging && !moving) {
    moving = true
    hidePanes()
    win.webContents.send('moving', true)
  }
  if (moveCoalesce === null) moveCoalesce = setTimeout(flushMove, MOVE_COALESCE_MS)
  if (!dragging) return
  clearTimeout(moveIdle)
  moveIdle = setTimeout(() => {
    moveIdle = null
    moving = false
    if (!win || win.isDestroyed()) return
    win.webContents.send('moving', false)
    syncPanes(lastRects)
  }, 140)
}

function hidePanes() {
  for (const pane of pool) {
    if (pane && !pane.isDestroyed() && pane.isVisible()) pane.hide()
  }
}

/**
 * Whether the acrylic windows are switched off entirely.
 *
 * Below a certain size they cannot be right. Windows will not make a window
 * shorter than about 39 device pixels -- `minHeight: 1` does not move it, nor
 * does making the window resizable -- and the thinnest cards are already close
 * to that at scale 1. Shrink past it and the frost stops shrinking with its
 * card and stands proud of it: a slab of acrylic sticking out past the edge of
 * the thing it is supposed to be behind. There is no size at which that is
 * preferable to no frost, so below the floor the renderer asks for the panes to
 * be suspended and paints the cards' backgrounds in CSS instead.
 *
 * Suspending hides the windows rather than destroying them, for the same reason
 * the pool exists at all: building a BrowserWindow is the slow part, and a
 * destroy/recreate cycle would put the ~0.1s of frostless lag back on every trip
 * across the threshold -- exactly the boundary the user is dragging back and
 * forth across while choosing a size. Ten hidden windows cost nothing that
 * matters; a visible stutter does.
 */
let panesSuspended = false

function setPanesSuspended(on) {
  const next = Boolean(on)
  if (next === panesSuspended) return
  panesSuspended = next
  trace('panes', next ? 'suspended' : 'resumed')
  if (next) {
    // The same primitive a drag uses, for the same reason: get the frost off
    // the screen in one call, before the layout it belongs to has changed.
    hidePanes()
    // And forget the geometry with it. `repositionPanes` runs on every window
    // move, including while suspended, and would otherwise keep walking the
    // panes around against rectangles measured at a scale that no longer
    // exists.
    lastRects = []
    return
  }
  // Nothing is shown here, deliberately. Resuming is not the end of a drag: a
  // drag ends with the cards exactly where the last batch said they were, so
  // `syncPanes(lastRects)` is correct there. A resume follows a size change,
  // so the last batch describes a layout that is gone. The renderer sends a
  // fresh measurement as soon as it has laid out; the frost comes back with
  // that. The cost is a few frames of no frost, which reads as the frost
  // catching up -- against a frame of frost in the wrong place, which reads as
  // the widget being broken.
}

function destroyPanes() {
  for (const pane of pool) if (pane && !pane.isDestroyed()) pane.destroy()
  pool.length = 0
  panesSuspended = false
}

// ── position memory ───────────────────────────────────────────────────────────

const POS_FILE = path.join(app.getPath('userData'), 'position.json')

const FULL_SIZE = { width: 380, height: 560 }

/**
 * How far the tab runs off the edge of the screen, and how far in from a corner.
 *
 * The bleed is not decoration. A card's frost is a DWM-acrylic window, and the
 * only rounding DWM will give one is its own fixed preference -- about 8px, with
 * no parameter (see the radius note in index.css). A tab that began exactly at
 * the screen edge would therefore show two rounded notches biting out of that
 * edge. Ten pixels of it are pushed past the edge instead, so those corners are
 * cut off by the screen and the tab reads as hanging from it rather than
 * floating near it. `MiniBar` pads the same amount back on, on whichever side
 * the bleed is -- the two numbers have to agree, and they are written down in
 * both places.
 */
const TAB_BLEED = 10
const TAB_INSET = 16

/**
 * A dock is an edge plus a place along it.
 *
 * The edge decides the tab's shape -- a row of dials on the top, a column on
 * either side -- which is the renderer's business; the place along it is pure
 * arithmetic and stays here. That split is why the main process tells the page
 * about an edge change and nothing else.
 *
 * The bottom edge was left out at first on the grounds that the taskbar lives
 * there and a tab overhanging it would sit on top of the Start button. That
 * reasoning was wrong: every dock is computed against `screen.workArea`, which
 * already has the taskbar subtracted from it, so the bottom of the work area is
 * the top of the taskbar and nothing ever overlaps it. The bleed is the only
 * part that crosses that line, and ten pixels of a tab tucked behind the
 * taskbar is exactly the effect the bleed exists to produce. Bottom is a real
 * edge, and it behaves as top does -- a horizontal row, with the same three
 * stops along it.
 */
const EDGES = ['top', 'bottom', 'left', 'right']
/**
 * The two edges a tab lies along as a row rather than a column.
 *
 * The shape is the renderer's business, but the arithmetic here has to agree
 * with it: which axis the tab is placed along, and which of its two dimensions
 * the stops are measured against, both follow from this and nothing else.
 */
const HORIZONTAL_EDGES = ['top', 'bottom']
/**
 * How much nearer another edge has to be before the tab leaves the one it is
 * on, as a fraction of the screen. The boundaries between three edges are
 * lines, and a drop that lands on one would otherwise be a coin toss; this
 * settles it in favour of not moving.
 */
const EDGE_STICK = 0.03
const ALONGS = ['start', 'center', 'end']

/** The expanded position, the mode, and where the tab is docked. */
let freePos = null
let tabbed = false
let tabEdge = 'top'
let tabAlong = 'end'
let tabSize = null
/**
 * The hand-set widget size. Held here only to be written down and handed back
 * at the next launch -- the scaling itself is entirely the page's business
 * (CSS `zoom` on the shell), and the window simply follows the content, which
 * is already the right size because zoom is a layout scale.
 */
let scale = 1

function readSaved() {
  try { return JSON.parse(fs.readFileSync(POS_FILE, 'utf8')) } catch { return null }
}

/** First run: the top right, where a status widget is least in the way. */
function defaultFree(size) {
  const area = screen.getPrimaryDisplay().workArea
  return { x: area.x + area.width - size.width - 24, y: area.y + 24 }
}

/**
 * A remembered position, forced back onto a screen that is actually attached --
 * otherwise a monitor unplugged since the last run parks the widget somewhere
 * with no way to drag it back.
 */
function clampToScreen(pos, size) {
  const area = screen.getDisplayNearestPoint(pos).workArea
  return {
    x: Math.min(Math.max(pos.x, area.x), area.x + area.width - size.width),
    y: Math.min(Math.max(pos.y, area.y), area.y + area.height - size.height),
  }
}

/** The point that decides which display the widget is currently on. */
function anchor() {
  if (!win || win.isDestroyed()) return null
  const b = win.getBounds()
  return { x: b.x + Math.round(b.width / 2), y: b.y + Math.round(b.height / 2) }
}

function workAreaAt(point) {
  const at = point ?? anchor()
  return (at ? screen.getDisplayNearestPoint(at) : screen.getPrimaryDisplay()).workArea
}

/** Where the tab starts along its edge: inset from one corner, or centred. */
function alongStop(origin, extent, size) {
  if (tabAlong === 'start') return origin + TAB_INSET
  if (tabAlong === 'end') return origin + extent - size - TAB_INSET
  return origin + Math.round((extent - size) / 2)
}

/**
 * Where the tab sits: hard against its edge, at its place along it.
 *
 * `at` is the point that decides *which display* this is all measured on, and
 * it is not optional on any path that follows a drag. Left to its default it
 * falls back to the window's own centre, which during and just after a gesture
 * is the one place that cannot be trusted -- see `workAreaAt`.
 *
 * Each edge pins one coordinate and lets `alongStop` choose the other. The
 * pinned one is pushed past the work area, outwards, by `bleedFor`: negative
 * at the top and left, past the far corner at the bottom and right, so the tab
 * hangs off the screen by the same amount whichever edge it is on -- unless
 * that edge is a seam with another monitor, where it sits flush instead.
 */
function tabBounds(width, height, at) {
  const area = workAreaAt(at)
  const displays = screen.getAllDisplays().map((d) => d.bounds)
  switch (tabEdge) {
    case 'top': {
      const r = { x: alongStop(area.x, area.width, width), y: area.y, width, height }
      return { ...r, y: r.y - bleedFor('top', r, displays) }
    }
    case 'bottom': {
      const r = { x: alongStop(area.x, area.width, width), y: area.y + area.height - height, width, height }
      return { ...r, y: r.y + bleedFor('bottom', r, displays) }
    }
    case 'left': {
      const r = { x: area.x, y: alongStop(area.y, area.height, height), width, height }
      return { ...r, x: r.x - bleedFor('left', r, displays) }
    }
    default: {
      const r = { x: area.x + area.width - width, y: alongStop(area.y, area.height, height), width, height }
      return { ...r, x: r.x + bleedFor('right', r, displays) }
    }
  }
}

/**
 * How far the tab may hang past `edge`: TAB_BLEED, or 0 on a monitor seam.
 *
 * `rect` is the tab placed flush against its work-area edge; `displays` is
 * every display's `bounds`. The bleed is the TAB_BLEED-wide strip just beyond
 * that edge, along the tab's own span. On a bare screen edge those pixels are
 * off every display, and behind the taskbar they are on the tab's *own*
 * display -- both fine, both the intended effect. But on a seam they belong to
 * the neighbouring monitor, where the overhang is not cut off at all and shows
 * as a thin strip of the card's border on the wrong screen. So: any display
 * that does not hold the tab itself and overlaps that strip means no bleed.
 * Pure, so the tests can feed it a desktop.
 */
function bleedFor(edge, rect, displays) {
  const strip = {
    top: { x: rect.x, y: rect.y - TAB_BLEED, width: rect.width, height: TAB_BLEED },
    bottom: { x: rect.x, y: rect.y + rect.height, width: rect.width, height: TAB_BLEED },
    left: { x: rect.x - TAB_BLEED, y: rect.y, width: TAB_BLEED, height: rect.height },
    right: { x: rect.x + rect.width, y: rect.y, width: TAB_BLEED, height: rect.height },
  }[edge]
  if (!strip) return TAB_BLEED
  const overlaps = (a, b) => a.x < b.x + b.width && b.x < a.x + a.width
    && a.y < b.y + b.height && b.y < a.y + a.height
  const neighbour = (displays ?? []).some((d) => d && !overlaps(d, rect) && overlaps(d, strip))
  return neighbour ? 0 : TAB_BLEED
}

/**
 * Which edge the tab was dropped nearest.
 *
 * A *fraction* of the screen, not a pixel distance: on a 2560x1440 display a
 * raw comparison makes the top edge win almost everywhere, because there is so
 * much less screen to cross vertically.
 */
function resolveEdge(point) {
  // The pointer's display, not the window's. The two disagree by half a tab
  // for the whole of every drag -- the hand is in the middle of the thing it is
  // carrying -- and on a multi-monitor desktop half a tab is enough to land the
  // two on opposite sides of a seam. When that happens the pointer is compared
  // against some *other* screen's rectangle, and the edge it picks is an edge
  // of a screen the user is not pointing at.
  const area = workAreaAt(point)
  const near = {
    top: (point.y - area.y) / area.height,
    bottom: (area.y + area.height - point.y) / area.height,
    left: (point.x - area.x) / area.width,
    right: (area.x + area.width - point.x) / area.width,
  }
  const best = EDGES.reduce((b, e) => (near[e] < near[b] ? e : b), 'top')
  // Ties break in favour of staying put, so that a nudge does not send the tab
  // to the far side of the screen. The margin is small on purpose: a drag that
  // really is heading for another edge has to win, and by the time the button
  // comes up the user has already aimed.
  if (best !== tabEdge && near[best] > near[tabEdge] - EDGE_STICK) return tabEdge
  return best
}

/** Which of the three places along that edge the pointer is nearest. */
function resolveAlong(point, width, height) {
  // The pointer's display, for the same reason as `resolveEdge`: the stop is
  // measured as an offset into a particular screen's work area, so getting the
  // screen wrong puts the tab at the right stop on the wrong monitor.
  const area = workAreaAt(point)
  const horizontal = HORIZONTAL_EDGES.includes(tabEdge)
  const pos = horizontal ? point.x : point.y
  const origin = horizontal ? area.x : area.y
  const extent = horizontal ? area.width : area.height
  const size = horizontal ? width : height
  const stops = {
    start: origin + TAB_INSET + size / 2,
    center: origin + extent / 2,
    end: origin + extent - TAB_INSET - size / 2,
  }
  tabAlong = ALONGS.reduce((best, k) =>
    (Math.abs(stops[k] - pos) < Math.abs(stops[best] - pos) ? k : best), 'center')
}

/**
 * The pointer, as of the last drag message, in screen coordinates.
 *
 * The hand is the thing being followed, not the window. The window is a poor
 * proxy for two reasons: its centre moves when the tab reshapes mid-drag, so
 * the edge decision shifts under itself; and a tab grabbed near one end sits
 * well off to the side of where the user is actually pointing.
 */
let pointer = null

/**
 * Where the pointer was released, while the tab is still the wrong shape for
 * its new edge. Only set when the edge somehow changed at the very last moment
 * -- normally the preview below has already reshaped it -- and it is what lets
 * that late reshape land on a dock rather than wherever the hand happened to be.
 */
let dropPoint = null

/**
 * The tab's size as the page measured it, not as Windows hands it back.
 *
 * Reading a window's own bounds and setting them again is not the no-op it
 * looks like on a fractional-scale display. Bounds are DIPs, the window is
 * really device pixels, and the round trip rounds twice: at scaleFactor 1.65
 * every window on this machine comes back one or two DIPs larger than it was
 * asked for. Feed that answer into the next dock and the size grows again, and
 * again, once per drop.
 *
 * On the top and left edges that is invisible, because the coordinate those
 * docks pin -- `area.y - bleed`, `area.x - bleed` -- does not mention
 * the size at all. The bottom and right docks pin the *far* edge instead, by
 * subtracting the size from it, so every phantom pixel of height comes straight
 * back out as position: each drop on the bottom edge placed the tab another
 * pixel higher, which is the gap that opened above the taskbar and then grew,
 * and the jitter on repeated attempts was that same drift seen one step at a
 * time.
 *
 * `tabSize` is the renderer's own measurement of the mini bar and it is the
 * same number every time, so docking from it is idempotent. The window's bounds
 * remain the fallback for the one moment tabSize can be missing -- a drag
 * finished before the page has ever reported a tab size -- where being a pixel
 * out is better than not docking.
 */
function tabExtent(fallback) {
  return tabSize ?? { width: fallback.width, height: fallback.height }
}

/**
 * Put the tab on a dock when the drag ends.
 *
 * Nine resting places, and no others: the tab belongs to a screen edge, not to
 * an arbitrary point near one, so dragging chooses a dock rather than a
 * position. The gesture itself is free, which is what lets the tab be carried
 * to another monitor -- the dock is resolved against whichever display the
 * pointer was over.
 *
 * The tab keeps its shape for the whole gesture and changes it here, on the
 * drop. Reshaping *during* the drag was tried -- it makes the destination
 * visible while there is still time to change it -- and it is worse to use: the
 * thing under the hand becomes a different thing mid-gesture, and it has to jump
 * to stay under the cursor when it does.
 *
 * Landing on a new edge is therefore two steps. A row cannot be placed on a side
 * edge, so the page is asked to reshape and the size it reports back is what
 * finishes the job -- measured against `dropPoint`, because by then the window
 * is no longer where the drop happened.
 */
function snapTab() {
  if (!win || win.isDestroyed()) return
  const b = win.getBounds()
  const size = tabExtent(b)
  const point = pointer ?? { x: b.x + b.width / 2, y: b.y + b.height / 2 }
  const before = tabEdge
  tabEdge = resolveEdge(point)
  if (tabEdge !== before) {
    dropPoint = point
    win.webContents.send('dock', tabEdge)
    return
  }
  dropPoint = null
  resolveAlong(point, size.width, size.height)
  win.setBounds(tabBounds(size.width, size.height, point))
}

function savePosition() {
  if (!win || win.isDestroyed()) return
  // A minimised window reports -32000,-32000; saving that would clamp the
  // widget onto whichever screen happens to be nearest and forget home.
  if (win.isMinimized()) return
  const [x, y] = win.getPosition()
  // While tabbed, the window's own position is the dock, which is derived from
  // the screen anyway. What has to survive is where the expanded widget was, so
  // that opening the tab puts it back rather than leaving it at the edge.
  const free = tabbed ? (freePos ?? { x, y }) : { x, y }
  // While the home display is unplugged the widget is only visiting another
  // screen; overwriting home with that would forget where it belongs.
  if (!displaced) {
    const d = screen.getDisplayNearestPoint(free)
    home = { id: d.id, label: d.label || '', x: free.x, y: free.y }
  }
  try {
    fs.mkdirSync(path.dirname(POS_FILE), { recursive: true })
    fs.writeFileSync(POS_FILE, JSON.stringify({
      ...free,
      tab: tabbed,
      edge: tabEdge,
      along: tabAlong,
      scale,
      ...(home ? { home } : {}),
      // Remembered so the first frame after a tabbed launch is the right shape:
      // the window is positioned from this size, and a guess that is out by
      // fifty pixels puts the tab visibly off its corner until the page has
      // measured itself.
      ...(tabSize ? { tabW: tabSize.width, tabH: tabSize.height } : {}),
    }))
  } catch { /* a widget that cannot remember where it was is still a widget */ }
}

// ── the Python sidecar ────────────────────────────────────────────────────────

function startSidecar() {
  const py = process.env.NET_WATCH_PYTHON || 'pythonw.exe'
  sidecar = spawn(py, [path.join(ROOT, 'sidecar.py')], {
    cwd: ROOT,
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
    env: { ...process.env, PYTHONIOENCODING: 'utf-8', PYTHONUNBUFFERED: '1' },
  })

  let buf = ''
  sidecar.stdout.setEncoding('utf8')
  sidecar.stdout.on('data', (chunk) => {
    buf += chunk
    // A message can be split across chunks, so only whole lines are parsed and
    // the remainder is carried forward.
    let nl
    while ((nl = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, nl).trim()
      buf = buf.slice(nl + 1)
      if (!line) continue
      try {
        const msg = JSON.parse(line)
        if (msg.t === 'hello') { flushStyleQueue(); announceWidget() }
        if (msg.t === 'fg') { onForeground(msg); continue }
        // Diagnostic: move the exit address after this many real readings, so
        // the changed-address warning can be seen without waiting for a tunnel
        // to drop. Every later reading carries the same fake value, so it is
        // one change rather than a flip-flop -- which is the thing being tested.
        //
        // Counted in readings, not milliseconds. A wall-clock trigger looks
        // equivalent and is not: the first network cycle can take ten seconds
        // when the geo lookups are slow, so the first reading the page ever saw
        // was already the fake one -- which is correctly *not* a change, and the
        // test failed while the feature worked.
        if (fakeIpAfter && msg.t === 'net' && ++netSeen > fakeIpAfter) {
          msg.ip = '203.0.113.9'          // TEST-NET-3, safe to print anywhere
        }
        // The AI messages pass through untouched -- `ai` now carries an
        // `accounts` array beside the existing claude/codex keys, and
        // `ai_providers` carries the whole vendor registry. Neither is
        // inspected here: which vendors exist and what a quota looks like is
        // decided in Python, and a shell that understood the payload would have
        // to be edited every time a vendor is added. It is also why none of it
        // is traced: the payload is quota data today and adjacent to
        // credentials by construction, and this log persists to disk.
        if (REPLAY_KINDS.has(msg?.t)) lastMsg.set(msg.t, msg)
        noteBillingSource(msg)
        toRenderer(msg)
      } catch { /* a half-written line is not worth crashing over */ }
    }
  })

  sidecar.stderr.setEncoding('utf8')
  sidecar.stderr.on('data', (d) => console.error('[sidecar]', d.trim()))
  sidecar.on('exit', (code) => {
    console.error('[sidecar] exited', code)
    // Nobody reports full-screen apps any more; a widget hidden for one must
    // not stay hidden for good.
    if (fsHidden) showAfterFullscreen('sidecar exited')
  })
  sidecar.on('error', (err) => console.error('[sidecar] spawn failed', err.message))
}

/**
 * The last message of each kind the pane cannot ask for again cheaply.
 *
 * `ai` arrives on a poll and would repair itself within a cycle, but the vendor
 * registry is announced once at sidecar start and is static after that. A
 * renderer that reloads -- dev server, or a crashed and restored view -- would
 * otherwise sit with an empty provider list until something else prompted the
 * sidecar to repeat itself, and the pane's "add account" picker is built
 * entirely from it. Replayed on load; it is public metadata, no credentials.
 */
const REPLAY_KINDS = new Set(['ai', 'ai_providers'])
const lastMsg = new Map()

function toRenderer(msg) {
  if (!win || win.isDestroyed()) return
  // webContents can be gone between the isDestroyed check and the send during
  // teardown, and an sidecar message must never be what closes the app.
  try { win.webContents.send('data', msg) } catch { /* window went away */ }
}

/** Re-send the sticky messages to a freshly loaded page. */
function replayToRenderer() {
  for (const msg of lastMsg.values()) toRenderer(msg)
}

// Billing accounts are bound from sidecar rows, never renderer fields.
const billingRows = new Map()
let lastNet = null
function noteBillingSource(msg) {
  if (msg?.t === 'net') lastNet = { ...msg, seenAt: Date.now() }
  if ((msg?.t === 'ai' || msg?.t === 'ai_accounts') && Array.isArray(msg.accounts)) {
    billingRows.clear()
    for (const a of msg.accounts) if (a && typeof a.id === 'string') billingRows.set(a.id, a)
  }
}
// ponytail: Chromium may use IPv6, proxies or another route than sidecar's
// IPv4 geo check. No verified same-egress enforcement exists, so stay blocked.
const billing = createBilling({ verifyContainment: async () => ({ ok: false, ipv4Only: false,
  sameEgress: false, direct: false, blocked: true, iran: null, cc: lastNet?.code, ip: lastNet?.ip,
  expiresAt: (lastNet?.seenAt ?? 0) + 5000 }) })
async function billingCommand(name, id) {
  const account = billingAccount(billingRows, id)
  let result = { status: 'invalid' }
  if (account) {
    try { result = await billing[name](account) } catch { result = { status: 'failed' } }
  }
  toRenderer({ t: 'billing', cmd: name, id, status: result.status, reason: result.reason ?? null })
}
const BILLING_COMMANDS = { billing_open: 'open', billing_collect: 'collect', billing_forget: 'forget' }

function toSidecar(cmd) {
  if (!sidecar || sidecar.killed || !sidecar.stdin.writable) return
  try { sidecar.stdin.write(JSON.stringify(cmd) + '\n') } catch { /* gone */ }
}

// ── renderer arguments ────────────────────────────────────────────────────────
//
// Everything below this line arrives from the renderer, and the renderer is the
// one part of this app that can be wrong about a number. A pointer leaving the
// window mid-drag, a monitor whose scale factor changes under the gesture, a
// measurement taken while an element is still laying out -- each of those has
// produced a NaN delta here.
//
// Passing one on is not a glitch. Electron's geometry setters are native: they
// reject a non-integer argument by throwing out of the IPC dispatcher rather
// than out of the handler that called them, so there is nothing to catch, and
// an uncaught throw there takes down the entire main process behind a dialog.
// The widget dies on a stray mouse move. So a message that cannot be trusted is
// dropped -- noted in the trace, invisible on screen -- and the window keeps the
// geometry it already had.

const MAX_COORD = 1e6 // outside any real desktop, still comfortably finite

/** A finite number, or null. */
function finiteNum(v) {
  const n = Number(v)
  return Number.isFinite(n) ? n : null
}

/** A finite screen coordinate or delta, rounded, or null. */
function finiteCoord(v) {
  const n = finiteNum(v)
  return n === null || Math.abs(n) > MAX_COORD ? null : Math.round(n)
}

/**
 * A finite, positive extent, rounded, or null.
 *
 * The `Math.max(1, ...)` is the only lower bound the main process still imposes
 * on a size the renderer reports, and it is kept on purpose: a zero-extent
 * window is not something the platform will make, so a measurement of 0 has to
 * become *something*. It is not a minimum widget size -- one device pixel is
 * smaller than anything the renderer can lay out -- it is the floor of the type.
 */
function finiteSize(v) {
  const n = finiteNum(v)
  return n === null || n < 0 || n > MAX_COORD ? null : Math.max(1, Math.round(n))
}

/** Fixed lookup destinations only; never an AI login/browser escape. */
const OPEN_HOSTS = new Set(['bgpview.io', 'ipqualityscore.com', 'scamalytics.com', 'bgp.he.net', 'ping.pe'])

// ── AI account commands ───────────────────────────────────────────────────────
//
// The multi-account pane sends strings -- a provider key, an account id, a
// label somebody typed -- and every one of them ends up on the sidecar's stdin,
// which is a newline-delimited JSON stream. JSON.stringify escapes a newline
// inside a string, so an embedded one cannot split a command in two by itself;
// the checks below exist because that guarantee holds only while every writer
// on this pipe stays strictly JSON, and because a control character in an
// account label is meaningless to the vault and corrupts any log it reaches.
//
// A bad argument is dropped and answered with an error message, never repaired.
// A silently truncated id is not a safer command, it is the same command aimed
// at a different account -- and removing the wrong account is the one mistake
// here that cannot be undone from the UI.
//
// Nothing below is vendor-aware on purpose. The provider key is checked for
// *shape* and forwarded; which vendors exist, and which of them can report a
// quota yet, is the Python side's business and changes without touching this.

const MAX_LABEL = 64   // a display name, not a document
const MAX_KEY = 128    // wide enough for a uuid or a hash, not for a payload

/** A renderer string safe to serialise onto the sidecar's stdin, or null. */
function safeText(v, max) {
  if (typeof v !== 'string') return null
  const s = v.trim()
  if (!s || s.length > max) return null
  // \n and \r are the framing characters of the protocol; the rest of C0, DEL
  // and the two Unicode line separators are here because they cannot be typed
  // into a label on purpose and they break a terminal that later prints one.
  if (/[\u0000-\u001f\u007f\u2028\u2029]/.test(s)) return null
  return s
}

/**
 * An identifier -- a provider key or an account id.
 *
 * Deliberately narrower than a label: these are looked up as dictionary keys
 * today, but a vault that keeps a credential copy per account is one refactor
 * away from deriving a filename from one, so no separator, no traversal and no
 * leading punctuation ever leaves here.
 */
function safeKey(v, max) {
  const s = safeText(v, max)
  if (!s || s.includes('..')) return null
  return /^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(s) ? s : null
}

/**
 * Every AI command the renderer may send, and the only fields each may carry.
 *
 * A table rather than a pass-through: the message that reaches the sidecar is
 * rebuilt from validated pieces, so an extra field the renderer invented -- or
 * had injected into it -- is dropped rather than forwarded. Each builder
 * returns the payload's fields, or null if an argument did not pass.
 */
const AI_COMMANDS = {
  ai_refresh: () => ({}),
  ai_accounts_list: () => ({}),
  ai_providers: () => ({}),
  // Pre-dates the vault: names the single-credential CLI to re-authenticate.
  ai_login: (c) => {
    const which = safeKey(c.which, MAX_KEY)
    return which ? { which } : null
  },
  ai_account_add: (c) => {
    const provider = safeKey(c.provider, MAX_KEY)
    if (!provider) return null
    // A blank label is not an error: the vault names the account after its
    // provider when the field is absent, and forwarding '' would override that
    // with an empty row in the list.
    if (c.label === undefined || c.label === null || c.label === '') return { provider }
    const label = safeText(c.label, MAX_LABEL)
    return label ? { provider, label } : null
  },
  ai_account_remove: (c) => {
    const id = safeKey(c.id, MAX_KEY)
    return id ? { id } : null
  },
  ai_account_rename: (c) => {
    const id = safeKey(c.id, MAX_KEY)
    const label = safeText(c.label, MAX_LABEL)
    return id && label ? { id, label } : null
  },
  ai_account_login: (c) => {
    const id = safeKey(c.id, MAX_KEY)
    return id ? { id } : null
  },
  ai_account_refresh: (c) => {
    const id = safeKey(c.id, MAX_KEY)
    return id ? { id } : null
  },
}

const MAX_COPY = 256   // an address or a latency figure, not a document

/**
 * The rest of the verbs the renderer may put on this channel.
 *
 * Split from AI_COMMANDS only because a refusal here is silent: these back a
 * button that fires and forgets, so there is no disabled row waiting on a
 * reply, and answering an `ai_error` for a copy click would surface an alarm
 * in the accounts pane about something that never happened there.
 *
 * The membership rule is what matters: this table is the set of verbs the
 * shipped UI actually sends, not the set the sidecar happens to understand.
 * The sidecar's dispatcher also answers ai_cred_scan, ai_cred_import,
 * ai_windsurf_cached, ai_login_cancel, open_log and style_pane; no call site
 * in app/src/ sends any of them, so they are deliberately absent and a
 * compromised renderer cannot reach them by naming one. style_pane in
 * particular is still sent -- by this process, from syncPanes, with a handle
 * the renderer never sees -- and that path does not come through here.
 */
const RENDERER_COMMANDS = {
  refresh: () => ({}),
  checks: () => ({}),
  net_toggle: () => ({}),
  copy: (c) => {
    // A figure read off a card. Numbers are accepted and stringified because
    // the sidecar's clipboard write calls .strip() on whatever arrives: a raw
    // number would be swallowed there as an exception, which is a copy button
    // that quietly does nothing.
    const raw = typeof c.text === 'number' && Number.isFinite(c.text)
      ? String(c.text) : c.text
    const text = safeText(raw, MAX_COPY)
    return text ? { text } : null
  },
}

/**
 * Tell the pane that a command of its was refused.
 *
 * Silence would be worse than the refusal: the UI disables a row while a
 * sign-in is in flight, and a command that never reaches the sidecar never
 * produces the reply that re-enables it. The reason is a fixed string -- the
 * offending value is not echoed back and not logged, because an id typed into
 * the wrong box is exactly the shape a pasted credential arrives in.
 */
function aiRefuse(name) {
  trace('cmd', 'refused', name)
  toRenderer({ t: 'ai_error', cmd: name, error: 'invalid arguments' })
}

// ── renderer IPC ──────────────────────────────────────────────────────────────

ipcMain.on('panes', (_e, rects) => {
  // `rects` is read for .length and .forEach immediately, and every field flows
  // into a pane's setBounds. A non-array throws; a NaN field survives as far as
  // the native call and then throws there. Drop the bad rows, keep the rest --
  // one card failing to measure should not blank the frost behind all of them.
  if (!Array.isArray(rects)) { trace('panes', 'dropped: not an array'); return }
  const clean = rects.filter((r) => r
    && finiteCoord(r.x) !== null && finiteCoord(r.y) !== null
    && finiteSize(r.w) !== null && finiteSize(r.h) !== null)
  if (clean.length !== rects.length) {
    trace('panes', 'dropped', rects.length - clean.length, 'of', rects.length)
  }
  trace('panes', clean.length, clean.map((r) => `${r.id}@${r.y}+${r.h}`).join(' '))
  syncPanes(clean)
})
ipcMain.on('panes-hide', () => hidePanes())
/**
 * Switch the acrylic windows off, or back on.
 *
 * The renderer owns the decision because only it knows the current scale and
 * the measured height of the thinnest card. The payload is a single boolean:
 * true to suspend, false to resume. Anything else is coerced, because a
 * malformed message here would leave the frost in whichever state it happened
 * to be in, and a stuck-on frost at a tiny size is the failure this exists to
 * prevent.
 */
ipcMain.on('frost-suspend', (_e, on) => setPanesSuspended(on))

// ── pets ──────────────────────────────────────────────────────────────────────
//
// The widget owns the roster; the overlay only ever draws the part of it that
// has been let loose on the desktop. That split is why every message here runs
// one way -- widget to overlay -- with the single exception of `pets-home`,
// which is a pet being handed back.

ipcMain.handle('pet-manifest', () => pets.getManifest())
ipcMain.handle('pets-bounds', () => pets.overlayBounds())
ipcMain.on('pets-sync', (_e, state) => pets.syncOverlay(state))
ipcMain.on('pets-interactive', (_e, v) => pets.setInteractive(Boolean(v)))
ipcMain.on('pets-home', (_e, id) => {
  if (win && !win.isDestroyed()) win.webContents.send('pet-home', id)
})

ipcMain.on('rust-export', (_e, p) => {
  try {
    const miniAi = typeof p?.miniAi === 'string' ? p.miniAi : null
    const petsRaw = typeof p?.pets === 'string' ? p.pets : null
    if ((miniAi?.length ?? 0) + (petsRaw?.length ?? 0) > rustbridge.MAX_EXPORT) { console.error('[rust-export] too large'); return }
    rustbridge.writeExport(RUST_EXPORT_FILE, rustbridge.buildExport(miniAi, petsRaw))
  } catch (err) { console.error('[rust-export] failed', err) }
})
// Only reached from the banner's Install click (renderer user gesture); never automatic.
ipcMain.on('rust-install', async () => {
  try {
    const dest = rustbridge.tempInstallerPath(app.getPath('temp'))
    await rustbridge.download(RUST_INSTALLER_URL, dest)
    spawn(dest, [], { detached: true, stdio: 'ignore' }).unref()
    app.quit()
  } catch (err) { console.error('[rust-install] failed', err) }
})

ipcMain.on('cmd', (_e, cmd) => {
  if (cmd?.cmd === 'quit') { app.quit(); return }
  if (cmd?.cmd === 'open') {
    let target = null
    try { if (typeof cmd.url === 'string') target = new URL(cmd.url) } catch { /* refuse below */ }
    if (!target || target.protocol !== 'https:' || !OPEN_HOSTS.has(target.hostname)
        || target.username || target.password || target.port) {
      trace('cmd', 'refused open')
      return
    }
    shell.openExternal(target.href)
    return
  }
  // Every verb is rebuilt from checked fields instead of being forwarded as it
  // arrived, and a verb that is in neither table is dropped here rather than
  // handed to the sidecar to reject. The difference matters: this channel is
  // the one thing a compromised renderer can still speak on, and the sidecar
  // understands strictly more verbs than the UI ever sends -- two of which
  // touch credential material. Forwarding the unknown ones made that gap
  // reachable; refusing them makes the set closed in the one place the
  // renderer cannot rewrite.
  const name = typeof cmd?.cmd === 'string' ? cmd.cmd : null
  if (name !== null && Object.hasOwn(BILLING_COMMANDS, name)) {
    const id = safeKey(cmd.id, MAX_KEY)
    if (!id) { aiRefuse(name); return }
    billingCommand(BILLING_COMMANDS[name], id)
    return
  }
  // Object.hasOwn, not `in` and not a bare lookup: an inherited member such as
  // 'constructor' or '__proto__' is not a command, and must not resolve to a
  // function that then gets called with renderer input.
  const isAi = name !== null && Object.hasOwn(AI_COMMANDS, name)
  const build = isAi ? AI_COMMANDS[name]
    : (name !== null && Object.hasOwn(RENDERER_COMMANDS, name)
      ? RENDERER_COMMANDS[name] : null)
  if (!build) {
    // Named, so the next mismatch between a UI build and this table shows up
    // as one traced line instead of a button that silently does nothing. The
    // verb only -- the payload is not logged, because an id typed into the
    // wrong box is exactly the shape a pasted credential arrives in.
    trace('cmd', 'dropped unknown verb', String(name))
    return
  }
  let fields = null
  // A builder reads fields off an object the renderer handed over; a getter
  // that throws there would come out of the IPC dispatcher and take the main
  // process down with it, which blanks the widget.
  try { fields = build(cmd) } catch { fields = null }
  if (!fields) {
    if (isAi) { aiRefuse(name); return }
    trace('cmd', 'refused', name)
    return
  }
  toSidecar({ cmd: name, ...fields })
})
/**
 * Size the window to the content, and move it if the mode has changed.
 *
 * `tab` is not a hint, it is the mode: a tab is positioned from its own width,
 * so the same message that reports a new size is the one that can place it
 * correctly. Doing the two as separate messages would show the tab at the old
 * width's offset for a frame, and the expanded widget at the screen edge for a
 * frame, which is the whole thing this shell exists to avoid.
 */
ipcMain.on('resize', (_e, msg) => {
  if (!win || win.isDestroyed()) return
  const tab = msg?.tab
  const w = finiteSize(msg?.width)
  const h = finiteSize(msg?.height)
  // A size that is not a number would be written to disk as the tab's remembered
  // geometry, so a single bad measurement would survive the restart that fixes
  // everything else. Drop it and keep the last good one.
  if (w === null || h === null) {
    trace('resize', 'dropped', String(msg?.width), String(msg?.height))
    return
  }
  trace('resize', `${win.getBounds().height} -> ${h}${tab ? ' (tab)' : ''}`)
  // A window that ends up bigger than its content leaves a dead, transparent
  // band around the cards. Say so in the log, so the next report of one comes
  // with numbers instead of a guess.
  setTimeout(() => {
    if (!win || win.isDestroyed() || dragging) return
    const b = win.getBounds()
    // DIP rounding at 165% scale alone is a few px; a dead band is tens.
    if (Math.abs(b.width - w) > 8 || Math.abs(b.height - h) > 8) {
      console.error(`[resize] asked ${w}x${h}${tab ? ' (tab)' : ''}, window is ${b.width}x${b.height}`)
    }
  }, 400)

  if (tab) {
    // Written down as soon as it settles, not at quit: this is what lets the
    // next launch open the window at the tab's real size, and so place it on
    // its dock correctly in the very first frame. Saving it only on the way out
    // means a crash -- or being killed -- loses it, and the tab starts at a
    // guessed size and visibly corrects itself.
    const grew = !tabSize || tabSize.width !== w || tabSize.height !== h
    tabSize = { width: w, height: h }
    if (!tabbed) {
      const [x, y] = win.getPosition()
      freePos = { x, y }
      tabbed = true
    }
    if (grew && !dragging) savePosition()
    // A reshape finishing a drag onto a new edge: this is the first size that
    // means anything on that edge, so it is the one that chooses the place
    // along it, measured against where the tab was actually let go of.
    if (dropPoint) {
      resolveAlong(dropPoint, w, h)
      const at = dropPoint
      dropPoint = null
      // `at`, not the default. By the time this arrives the window has been
      // reshaped where it lay -- a 480px row has become an 82px column -- so
      // its centre has moved, and it is the one coordinate in the whole
      // gesture guaranteed not to be where the drop happened.
      win.setBounds(tabBounds(w, h, at))
      savePosition()
      return
    }
    // A tab being dragged is not at its dock, and a content change mid-gesture
    // must not yank it back there under the hand holding it. It lands when the
    // button comes up.
    if (moving) win.setBounds({ ...win.getBounds(), width: w, height: h })
    else win.setBounds(tabBounds(w, h))
    return
  }
  if (tabbed) {
    tabbed = false
    const size = { width: w, height: h }
    win.setBounds({ ...clampToScreen(freePos ?? win.getBounds(), size), ...size })
    savePosition()
    return
  }
  win.setBounds({ ...win.getBounds(), width: w, height: h })
})
ipcMain.on('drag', (_e, msg) => {
  if (!win || win.isDestroyed()) return
  const dx = finiteCoord(msg?.dx)
  const dy = finiteCoord(msg?.dy)
  // This is the one that killed the app: setPosition is native and rejects a
  // NaN by throwing past this handler, so the crash arrived as a main-process
  // dialog in the middle of an ordinary drag. A frame with no usable delta is
  // simply not a move.
  if (dx === null || dy === null) {
    trace('drag', 'dropped', String(msg?.dx), String(msg?.dy))
    return
  }
  dragging = true
  // The pointer position is optional and independent: a bad one must not cost
  // us the move, it only means this frame does not update the edge guess.
  const px = finiteCoord(msg?.x)
  const py = finiteCoord(msg?.y)
  if (px !== null && py !== null) pointer = { x: px, y: py }
  const [x, y] = win.getPosition()
  win.setPosition(x + dx, y + dy)
})
// ── click-through on the empty part of the window ─────────────────────────────
//
// The window is a transparent rectangle, and Windows hands every click inside
// it to the widget -- including clicks on the empty space between and beside
// the cards, where nothing is drawn. Whenever the window ends up wider or
// taller than its cards (measured: 671 DIP wide around 372 DIP of cards after
// a scale change), that space is an invisible wall over whatever is behind it.
// The page reports whether the pointer is over a card; over nothing, the
// window ignores the mouse. `forward: true` keeps mousemove arriving, which is
// how the page notices the pointer coming back onto a card.
let passing = false
ipcMain.on('pass-through', (_e, on) => {
  if (!win || win.isDestroyed()) return
  const v = on === true
  if (v === passing) return
  passing = v
  win.setIgnoreMouseEvents(v, { forward: true })
})

ipcMain.on('scale', (_e, value) => {
  const n = Number(value)
  if (!Number.isFinite(n)) return
  scale = n
  savePosition()
})
ipcMain.on('drag-end', () => {
  // Cleared after the snap, not before: landing the tab on its dock is the last
  // move of the gesture, and it should finish the same way the rest of it ran --
  // frost hidden until the widget has been still for a moment.
  if (tabbed) snapTab()
  dragging = false
  savePosition()
})

// ── display hand-off ──────────────────────────────────────────────────────────

/**
 * The display the widget was put on, and where on it. Kept apart from
 * `freePos` because unplugging a monitor forces the widget onto another
 * screen, and that forced spot must not become the remembered one: when the
 * monitor comes back, the widget goes back to it. Matched by id first, then by
 * the monitor's name, since Windows can hand a reconnected panel a new id.
 */
let home = null
/** True while the home display is missing and the widget is parked elsewhere. */
let displaced = false
let relocateTimer = null

function validHome(h) {
  if (!h || !Number.isFinite(h.x) || !Number.isFinite(h.y)) return null
  return { id: h.id, label: typeof h.label === 'string' ? h.label : '', x: h.x, y: h.y }
}

function findDisplay(h) {
  if (!h) return null
  const all = screen.getAllDisplays()
  return all.find(d => d.id === h.id) ?? (h.label ? all.find(d => d.label === h.label) : null) ?? null
}

/** Is the window's centre on any attached display at all? */
function onSomeDisplay(b) {
  const cx = b.x + b.width / 2
  const cy = b.y + b.height / 2
  return screen.getAllDisplays().some(({ bounds: a }) =>
    cx >= a.x && cx < a.x + a.width && cy >= a.y && cy < a.y + a.height)
}

/**
 * Put the widget where it belongs after the set of displays changed: back on
 * its home display if that just returned, onto the nearest attached one if its
 * own display just went away, and inside a work area in every case.
 */
function relocate(reason) {
  relocateTimer = null
  if (!win || win.isDestroyed() || dragging) return
  console.error('[relocate]', reason, JSON.stringify(win.getBounds()))
  if (win.isMinimized()) { win.restore(); if (!fsHidden) win.showInactive() }
  const b = win.getBounds()
  const back = findDisplay(home)
  let target = null
  if (displaced && back) {
    displaced = false
    target = { x: home.x, y: home.y }
  } else if (!displaced && home && !back) {
    displaced = true
    target = tabbed ? (freePos ?? { x: b.x, y: b.y }) : { x: b.x, y: b.y }
  } else if (!onSomeDisplay(b)) {
    target = tabbed ? (freePos ?? { x: b.x, y: b.y }) : { x: b.x, y: b.y }
  }
  if (!target) return
  trace('relocate', reason, JSON.stringify(target), displaced)
  freePos = clampToScreen(target, FULL_SIZE)
  if (tabbed) win.setBounds(tabBounds(b.width, b.height, freePos))
  else win.setBounds({ ...clampToScreen(freePos, b), width: b.width, height: b.height })
  checkDisplay()
  repositionPanes()
  savePosition()
}

/** Windows reshuffles displays in bursts; act once it has settled. */
function scheduleRelocate(reason) {
  clearTimeout(relocateTimer)
  relocateTimer = setTimeout(() => relocate(reason), 800)
}

function watchDisplays() {
  screen.on('display-added', () => scheduleRelocate('display-added'))
  screen.on('display-removed', () => scheduleRelocate('display-removed'))
  screen.on('display-metrics-changed', () => scheduleRelocate('display-metrics'))
  // A lid closed on one desk and opened at another may deliver no display
  // event at all, only a resume.
  powerMonitor.on('resume', () => scheduleRelocate('resume'))
  powerMonitor.on('unlock-screen', () => scheduleRelocate('unlock'))
}

// ── full-screen apps ──────────────────────────────────────────────────────────
//
// The widget sits at the 'screen-saver' level so a maximised window cannot
// cover it. That is right while working and wrong over a game, a full-screen
// film or a YouTube video in F11: there it is a sticker on the picture. The
// sidecar watches the foreground window and reports whether it covers the whole
// monitor the widget is on (see fg_loop in sidecar.py); only then is the widget
// hidden, and it comes back the moment that stops being true -- alt+tab, Esc,
// F11 again. Off with NET_WATCH_FULLSCREEN_HIDE=0.
//
// The same report fixes the opposite complaint. Another always-on-top window
// opened later lands above this one, and it stays there; so whenever the
// foreground changes to something that is not full screen, the widget is put
// back on top.

const FS_HIDE = process.env.NET_WATCH_FULLSCREEN_HIDE !== '0'
const FG_SILENCE_MS = 6000
let fsHidden = false
let fgLastAt = 0
let gate = fsgate.initialGate()
let gateTimer = null

function widgetHwnd() {
  try {
    const b = win.getNativeWindowHandle()
    return b.length >= 8 ? Number(b.readBigUInt64LE(0)) : b.readUInt32LE(0)
  } catch { return 0 }
}

/** Tell the sidecar which window is ours, so it measures the right monitor. */
function announceWidget() {
  if (win && !win.isDestroyed()) toSidecar({ cmd: 'fg_widget', hwnd: widgetHwnd() })
}

// Reports are debounced by fsgate.js (no flicker while a window resizes into
// full screen, alt+tab's own surface ignored); this only carries out its verdict.
let lastFg = null

function onForeground(msg) {
  fgLastAt = Date.now()
  if (msg && !msg.transient) lastFg = msg
  runGate(msg)
}

function runGate(msg) {
  clearTimeout(gateTimer)
  gateTimer = null
  if (!win || win.isDestroyed()) return
  const r = fsgate.stepGate(gate, msg, Date.now(), FS_HIDE)
  gate = r.gate
  if (r.action === 'hide' && !fsHidden) hideForFullscreen(lastFg || msg || {})
  else if (r.action === 'show' && fsHidden) showAfterFullscreen(`foreground is ${lastFg?.cls || '?'}`)
  else if (r.action === 'raise' && !fsHidden) raiseWidget()
  if (r.waitMs) gateTimer = setTimeout(() => runGate(null), r.waitMs)
}

function hideForFullscreen(msg) {
  fsHidden = true
  console.error('[fullscreen] hidden --', msg.cls || '?', msg.why || '', 'covers the screen')
  hidePanes()
  pets.overlayWindow()?.hide()
  win.hide()
}

function showAfterFullscreen(why) {
  fsHidden = false
  gate = { ...gate, hidden: false, wish: null }   // forced shows reset the gate too
  console.error('[fullscreen] shown again --', why)
  if (!win || win.isDestroyed()) return
  win.showInactive()
  win.setAlwaysOnTop(true, 'screen-saver')
  pets.overlayWindow()?.showInactive()
  syncPanes(lastRects)
}

/** Back above whatever opened since. Never takes focus. */
function raiseWidget() {
  if (!win.isVisible()) return
  for (const pane of pool) {
    if (pane && !pane.isDestroyed() && pane.isVisible()) pane.moveTop()
  }
  win.setAlwaysOnTop(true, 'screen-saver')
  win.moveTop()
}

function watchLife() {
  for (const ev of ['suspend', 'resume', 'lock-screen', 'unlock-screen', 'shutdown']) {
    powerMonitor.on(ev, () => { dayLog.check(); console.error('[power]', ev) })
  }
  screen.on('display-added', (_e, d) => console.error('[display] added', d?.label || d?.id))
  screen.on('display-removed', (_e, d) => console.error('[display] removed', d?.label || d?.id))
  app.on('child-process-gone', (_e, d) =>
    console.error('[process] gone', d?.type, d?.reason, d?.exitCode))
  process.on('uncaughtException', (err) => console.error('[main] uncaught', err))
  process.on('unhandledRejection', (err) => console.error('[main] unhandled rejection', err))
  // The cut happens on the clock even on a quiet day with nothing to write.
  setInterval(() => {
    dayLog.check()
    if (fsHidden && Date.now() - fgLastAt > FG_SILENCE_MS) showAfterFullscreen('no foreground report')
  }, 3000)
}

// ── lifecycle ─────────────────────────────────────────────────────────────────

if (!app.requestSingleInstanceLock()) {
  app.quit()
} else {
  app.on('second-instance', () => win?.show())
  app.whenReady().then(() => {
    console.error('[start] pid', process.pid, 'electron', process.versions.electron,
      '-- log cut daily at', dayLog.rotateAt)
    watchLife()
    createWindow()
    win.webContents.once('did-finish-load', () => setTimeout(() => {
      try { win?.webContents.send('rust-export-request') } catch { /* window went away */ }
    }, 3000))
    watchDisplays()
    startSidecar()
  })
  app.on('window-all-closed', () => app.quit())
  app.on('before-quit', () => {
    console.error('[quit]')
    savePosition()
    destroyPanes()
    billing.closeAll()
    pets.closeOverlay()
    toSidecar({ cmd: 'quit' })
    if (sidecar && !sidecar.killed) setTimeout(() => sidecar.kill(), 250)
  })
}
