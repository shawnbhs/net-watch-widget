'use strict'
// Isolated, read-only browser billing reader. Main process only.
//
// Contract: the user signs in natively in a per-account persist partition.
// No desktop-browser cookies, no preload, no page-provided URLs, no scripts
// from the UI. Every request re-checks trusted geo/transport evidence; any doubt
// cancels the request and destroys the window. Only dates leave this module.
//
// ponytail: host allowlists and DOM label sets are research-based guesses with
// no real authenticated page fixtures; expect fail-closed "unknown" until each
// provider is validated live and its fixtures are added to the regression.
const crypto = require('node:crypto')

const MAX_AGE_MS = 24 * 60 * 60 * 1000
const COLLECT_TIMEOUT_MS = 10000
const MAX_RESULT_CHARS = 65536
// Isolated world: page scripts cannot patch fetch/DOM getters our collector uses.
const ISOLATED_WORLD = 1999

const PROVIDERS = {
  claude: { start: 'https://claude.ai/settings/billing', kind: 'claude_json',
    hosts: ['claude.ai', 'challenges.cloudflare.com', 'accounts.google.com'] },
  // Researched Cursor renewal (GetPlanInfo) is a Bearer RPC, not a browser
  // route; usage-summary billingCycleEnd is a usage cycle. No collector.
  cursor: { start: 'https://cursor.com/dashboard', kind: null,
    hosts: ['cursor.com', 'authenticator.cursor.sh'] },
  google: { start: 'https://one.google.com/settings', kind: 'dom',
    hosts: ['one.google.com', 'accounts.google.com', 'myaccount.google.com',
      'payments.google.com', 'www.gstatic.com', 'ssl.gstatic.com'] },
  replit: { start: 'https://replit.com/settings/billing', kind: 'dom', hosts: ['replit.com'] },
  copilot: { start: 'https://github.com/settings/billing', kind: 'dom',
    hosts: ['github.com', 'github.githubassets.com', 'avatars.githubusercontent.com'] },
}

for (const spec of Object.values(PROVIDERS)) { Object.freeze(spec.hosts); Object.freeze(spec) }
Object.freeze(PROVIDERS)

const RENEW_LABELS = new Set(['next billing date', 'next payment date', 'next charge date',
  'renews on', 'renewal date', 'next renewal date'])
const END_LABELS = new Set(['paid plan ends on', 'plan ends on', 'subscription ends on',
  'access ends on', 'ends on', 'expires on'])
const MONTHS = ['january', 'february', 'march', 'april', 'may', 'june', 'july', 'august',
  'september', 'october', 'november', 'december']

function partitionFor(provider, accountId) {
  const digest = crypto.createHash('sha256').update(`${provider}\0${accountId}`).digest('hex')
  return `persist:nw-billing-${provider}-${digest.slice(0, 24)}`
}

function allowedUrl(provider, raw) {
  const spec = PROVIDERS[provider]
  if (!spec || typeof raw !== 'string') return false
  let u
  try { u = new URL(raw) } catch { return false }
  return u.protocol === 'https:' && !u.username && !u.password && !u.port &&
    spec.hosts.includes(u.hostname)
}

async function containmentOk(verify, now) {
  try {
    const p = await verify()
    // ponytail: native Chromium has no verified per-session IPv4-only,
    // same-egress transport here. Keep blocked until that boundary exists.
    return !!p && p.ok === true && p.ipv4Only === true && p.sameEgress === true &&
      p.direct === true && p.blocked === false && p.iran === false &&
      typeof p.cc === 'string' && /^[A-Z]{2}$/.test(p.cc) && p.cc !== 'IR' &&
      typeof p.ip === 'string' && /^(?:\d{1,3}\.){3}\d{1,3}$/.test(p.ip) &&
      p.ip.split('.').every(n => Number(n) <= 255) &&
      Number.isFinite(p.expiresAt) && p.expiresAt > now() && p.expiresAt <= now() + 5000
  } catch { return false }
}

const pad = (n) => String(n).padStart(2, '0')
function realDay(y, m, d) {
  const t = Date.UTC(y, m - 1, d)
  const x = new Date(t)
  return x.getUTCFullYear() === y && x.getUTCMonth() === m - 1 && x.getUTCDate() === d
    ? `${y}-${pad(m)}-${pad(d)}` : null
}

// Zoned ISO instant, ISO day, or unambiguous English month-name day. Anything
// else (numbers, slashed locale dates, zoneless times, markup) is unknown.
function parseDate(v) {
  if (typeof v !== 'string' || v.length > 40) return null
  const s = v.trim()
  let m = s.match(/^(\d{4})-(\d{2})-(\d{2})$/)
  if (m) { const day = realDay(+m[1], +m[2], +m[3]); return day && { day } }
  m = s.match(/^(\d{4})-(\d{2})-(\d{2})T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$/)
  if (m) {
    const at = Date.parse(s)
    return realDay(+m[1], +m[2], +m[3]) && Number.isFinite(at) ? { at } : null
  }
  m = s.toLowerCase().match(/^([a-z]+) (\d{1,2}), (\d{4})$/) || s.toLowerCase().match(/^(\d{1,2}) ([a-z]+),? (\d{4})$/)
  if (!m) return null
  const [mon, d] = /^\d/.test(m[1]) ? [m[2], m[1]] : [m[1], m[2]]
  const idx = MONTHS.indexOf(mon)
  const day = idx >= 0 && realDay(+m[3], idx + 1, +d)
  return day ? { day } : null
}

function pick(...vals) { return vals.find((v) => v !== undefined && v !== null) }

function claudeCandidate(p) {
  const end = pick(p.plan_ending_at, p.plan_ending_before)
  if (end !== undefined) return { event: 'ends', value: end, source: 'claude.subscription_details.plan_ending' }
  const next = pick(p.next_charge_at, p.next_charge_date)
  if (next === undefined || /cancel/i.test(String(p.status ?? ''))) return null
  return { event: 'renews', value: next, source: 'claude.subscription_details.next_charge' }
}

function cursorCandidate(p) {
  const v = p.planInfo?.billingCycleEnd
  return v === undefined ? null : { event: 'period_end', value: v, source: 'cursor.GetPlanInfo.planInfo.billingCycleEnd', zonedOnly: true }
}

const normLabel = (s) => (typeof s === 'string' ? s.replace(/\s+/g, ' ').trim().replace(/:$/, '').toLowerCase() : '')

function domCandidate(p) {
  const rows = Array.isArray(p.rows) ? p.rows : []
  const hits = []
  for (const r of rows) {
    const label = normLabel(r?.label)
    if (RENEW_LABELS.has(label)) hits.push({ event: 'renews', value: r.value })
    else if (END_LABELS.has(label)) hits.push({ event: 'ends', value: r.value })
  }
  return hits.length === 1 ? { ...hits[0], source: 'billing_page.label' } : null
}

const CANDIDATES = { claude: claudeCandidate, cursor: cursorCandidate, google: domCandidate, replit: domCandidate, copilot: domCandidate }

function unknown(provider, accountId, reason) {
  return { status: 'unknown', provider, accountId, event: null, at: null, day: null, precision: null, source: null, reason }
}

const normId = (s) => (typeof s === 'string' ? s.trim().toLowerCase() : '')

/** Pure: never infers dates, never attaches one without a verified identity. */
function parseBilling({ provider, accountId, payload, identity, expectedIdentity, observedAt, now }) {
  const fail = (reason) => unknown(provider, accountId, reason)
  if (!CANDIDATES[provider]) return fail('unsupported provider')
  if (!normId(expectedIdentity) || normId(identity) !== normId(expectedIdentity)) return fail('account identity not verified')
  if (!Number.isFinite(observedAt) || !Number.isFinite(now) || observedAt > now || now - observedAt > MAX_AGE_MS) return fail('stale or undated reading')
  if (!payload || typeof payload !== 'object') return fail('no payload')
  const c = CANDIDATES[provider](payload)
  const d = c && parseDate(c.value)
  if (!d || (c.zonedOnly && d.at === undefined)) return fail('no unambiguous billing date')
  const today = new Date(now).toISOString().slice(0, 10)
  if ((d.at !== undefined && d.at <= now) || (d.day && d.day < today)) return fail('date already past')
  return { status: 'ok', provider, accountId, event: c.event, at: d.at ?? null, day: d.day ?? null,
    precision: d.at !== undefined ? 'instant' : 'day', source: c.source, observedAt, reason: null }
}

// Fixed in-page collectors. They return identity text plus raw candidates only;
// the parser above decides. Never built from UI or page input.
const DOM_SCRIPT = `(() => {
  const visible = (e) => e && e.getClientRects().length && getComputedStyle(e).visibility === 'visible'
  const t = (e) => (visible(e) && e.innerText || '').replace(/\\s+/g, ' ').trim()
  const rows = []
  for (const dt of document.querySelectorAll('dt')) { const dd = dt.nextElementSibling; if (visible(dt) && visible(dd) && dd.tagName === 'DD') rows.push({ label: t(dt), value: t(dd) }) }
  for (const th of document.querySelectorAll('tr > th')) { const td = th.nextElementSibling; if (visible(th) && visible(td) && td.tagName === 'TD') rows.push({ label: t(th), value: t(td) }) }
  const ids = rows.filter((r) => /^(email|email address|signed in as)$/i.test(r.label.replace(/:$/, '')))
  return { identity: ids.length === 1 ? ids[0].value : '', rows: rows.slice(0, 200) }
})()`
const CLAUDE_SCRIPT = `(async () => {
  const get = async (p) => { const r = await fetch(p, { credentials: 'same-origin' }); return r.ok ? r.json() : null }
  const orgs = await get('/api/organizations')
  if (!Array.isArray(orgs) || orgs.length !== 1 || !/^[0-9a-f-]{36}$/i.test(orgs[0] && orgs[0].uuid)) return { identity: '', payload: null }
  const payload = await get('/api/organizations/' + orgs[0].uuid + '/subscription_details')
  const dom = ${DOM_SCRIPT}
  return { identity: dom.identity, payload }
})()`
const SCRIPTS = { claude_json: CLAUDE_SCRIPT, dom: DOM_SCRIPT }

const ACCOUNT_KEYS = new Set(['provider', 'accountId', 'expectedIdentity'])
function validAccount(a) {
  return !!a && typeof a === 'object' && Object.keys(a).every((k) => ACCOUNT_KEYS.has(k)) &&
    !!PROVIDERS[a.provider] && typeof a.accountId === 'string' && /^[\w.@:-]{1,128}$/.test(a.accountId) &&
    (a.expectedIdentity === undefined || typeof a.expectedIdentity === 'string')
}

function createBilling({ electron = require('electron'), verifyContainment, now = Date.now } = {}) {
  if (typeof verifyContainment !== 'function') throw new TypeError('verifyContainment required')
  const windows = new Map() // partition -> BrowserWindow
  const hardened = new Set()
  const gate = () => containmentOk(verifyContainment, now)
  const kill = (partition) => { const w = windows.get(partition); windows.delete(partition); if (w && !w.isDestroyed()) w.destroy() }

  function harden(provider, partition) {
    const ses = electron.session.fromPartition(partition)
    if (hardened.has(partition)) return
    hardened.add(partition)
    ses.setPermissionRequestHandler((_wc, _perm, cb) => cb(false))
    ses.setPermissionCheckHandler(() => false)
    if (ses.setDevicePermissionHandler) ses.setDevicePermissionHandler(() => false)
    ses.on('will-download', (e) => e.preventDefault())
    ses.webRequest.onBeforeRequest((details, cb) => {
      // Electron callback remains pending until fresh trusted proof arrives.
      gate().then(ok => {
        cb({ cancel: !(ok && allowedUrl(provider, details.url)) })
        if (!ok) kill(partition)
      }).catch(() => { cb({ cancel: true }); kill(partition) })
    })
  }

  function guardContents(provider, wc) {
    wc.setWindowOpenHandler(() => ({ action: 'deny' }))
    // Synchronous navigation hooks enforce hosts; async onBeforeRequest gates traffic.
    const stop = (e, url) => { if (!allowedUrl(provider, e?.url ?? url)) e.preventDefault() }
    for (const ev of ['will-navigate', 'will-redirect', 'will-frame-navigate']) wc.on(ev, stop)
    wc.on('will-attach-webview', (e) => e.preventDefault())
  }

  async function open(account) {
    if (!validAccount(account)) return { status: 'invalid' }
    if (!await gate()) return { status: 'blocked', reason: 'browser IPv4-only same-egress transport not verified' }
    const { provider, accountId } = account
    const partition = partitionFor(provider, accountId)
    harden(provider, partition)
    try { await electron.session.fromPartition(partition).setProxy({ mode: 'direct' }) } catch { return { status: 'blocked', reason: 'direct browser transport unavailable' } }
    let win = windows.get(partition)
    if (!win || win.isDestroyed()) {
      win = new electron.BrowserWindow({ width: 1000, height: 760, autoHideMenuBar: true, title: `Billing sign-in: ${provider}`,
        webPreferences: { partition, nodeIntegration: false, contextIsolation: true, sandbox: true, webSecurity: true,
          allowRunningInsecureContent: false, webviewTag: false, navigateOnDragDrop: false, devTools: false, spellcheck: false } })
      guardContents(provider, win.webContents)
      windows.set(partition, win)
      win.on('closed', () => { if (windows.get(partition) === win) windows.delete(partition) })
    }
    try { await win.loadURL(PROVIDERS[provider].start) } catch { return { status: 'load_failed' } }
    return { status: 'login_required', reason: 'sign in in the opened window, then collect' }
  }

  async function collect(account) {
    if (!validAccount(account)) return { status: 'invalid' }
    const { provider, accountId, expectedIdentity } = account
    const partition = partitionFor(provider, accountId)
    if (!await gate()) { kill(partition); return { status: 'blocked', reason: 'browser IPv4-only same-egress transport not verified' } }
    if (!expectedIdentity) return unknown(provider, accountId, 'trusted stored identity unavailable')
    const kind = PROVIDERS[provider].kind
    if (!kind) return unknown(provider, accountId, 'no researched browser billing route')
    const win = windows.get(partition)
    if (!win || win.isDestroyed()) return { status: 'not_open' }
    const page = new URL(win.webContents.getURL()), start = new URL(PROVIDERS[provider].start)
    if (page.origin !== start.origin || page.pathname !== start.pathname) return unknown(provider, accountId, 'off-allowlist page')
    const collectedUrl = win.webContents.getURL()
    let raw, timer
    try {
      raw = await Promise.race([win.webContents.executeJavaScriptInIsolatedWorld(ISOLATED_WORLD, [{ code: SCRIPTS[kind] }], false),
        new Promise((_, rej) => { timer = setTimeout(() => rej(new Error('timeout')), COLLECT_TIMEOUT_MS); timer.unref?.() })])
    } catch { return unknown(provider, accountId, 'collection failed') }
    finally { clearTimeout(timer) }
    if (!await gate()) { kill(partition); return { status: 'blocked', reason: 'browser IPv4-only same-egress transport not verified' } }
    if (win.isDestroyed() || windows.get(partition) !== win || win.webContents.getURL() !== collectedUrl) return unknown(provider, accountId, 'page changed during collection')
    let size
    try { size = JSON.stringify(raw ?? null).length } catch { size = Infinity }
    if (!raw || typeof raw !== 'object' || size > MAX_RESULT_CHARS) return unknown(provider, accountId, 'malformed collection')
    return { ...unknown(provider, accountId, 'experimental collector; authenticated page not validated'), experimental: true }

  }

  async function forget(account) {
    if (!validAccount(account)) return { status: 'invalid' }
    const partition = partitionFor(account.provider, account.accountId)
    kill(partition)
    await electron.session.fromPartition(partition).clearStorageData()
    return { status: 'forgotten' }
  }

  const closeAll = () => { for (const p of [...windows.keys()]) kill(p) }
  return { open, collect, forget, closeAll }
}

/** Main-process account binding from sidecar rows; renderer supplies only id. */
function billingAccount(rows, id) {
  const row = rows?.get?.(id)
  if (!row || row.id !== id || !PROVIDERS[row.provider]) return null
  const a = { provider: row.provider, accountId: id }
  if (typeof row.billing_identity === 'string' && row.billing_identity) a.expectedIdentity = row.billing_identity
  return validAccount(a) ? a : null
}

module.exports = { billingAccount, createBilling, parseBilling, partitionFor, allowedUrl, PROVIDERS, MAX_AGE_MS }
