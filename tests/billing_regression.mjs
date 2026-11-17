// Offline synthetic fixtures, NOT authenticated provider-page validation.
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import vm from 'node:vm'
import { EventEmitter } from 'node:events'
const require = createRequire(import.meta.url)
let billing
try { billing = require('../app/electron/billing.js') } catch (e) {
  if (e.code !== 'MODULE_NOT_FOUND') throw e
}
assert.ok(billing, 'billing module must exist')
const { parseBilling, createBilling, partitionFor, allowedUrl } = billing
let checks = 0
const check = (value, expected) => { assert.deepEqual(value, expected); checks++ }
const now = Date.parse('2026-11-16T12:00:00Z')
const base = { provider: 'claude', accountId: 'local-1', expectedIdentity: 'person@example.test', identity: 'person@example.test', observedAt: now, now }
const parse = (payload, extra = {}) => parseBilling({ ...base, payload, ...extra })
check(parse({ next_charge_at: '2026-12-16T12:00:00Z' }).event, 'renews')
check(parse({ next_charge_at: '2026-12-16T12:00:00Z', plan_ending_at: '2026-12-01T12:00:00Z' }).event, 'ends')
check(parse({ next_charge_date: '2026-12-16' }).precision, 'day')
check(parse({ next_charge_date: '2026-12-16' }).at, null)
for (const extra of [{ identity: '' }, { expectedIdentity: '' }, { identity: 'other@example.test' }, { observedAt: now - 86400001 }, { observedAt: now + 1 }]) {
  check(parse({ next_charge_at: '2026-12-16T12:00:00Z' }, extra).status, 'unknown')
}
for (const date of ['2026-02-30', '2026-12-16T12:00:00', '<b>2026-12-16</b>', '12/16/2026', 1797422400]) {
  check(parse({ next_charge_at: date }).status, 'unknown')
}
check(parse({ quota_reset_date: '2026-12-16' }).status, 'unknown')
check(parse({ planInfo: { billingCycleEnd: '2026-12-16T12:00:00Z' } }, { provider: 'cursor' }).event, 'period_end')
check(parse({ billingCycleEnd: '2026-12-16' }, { provider: 'cursor' }).status, 'unknown')
for (const provider of ['google', 'replit', 'copilot']) {
  const payload = { rows: [{ label: 'Next billing date', value: '2026-12-16' }] }
  check(parse(payload, { provider }).event, 'renews')
  check(parse({ rows: [{ label: 'Paid plan ends on', value: '2026-12-16' }] }, { provider }).event, 'ends')
  for (const label of ['Quota resets on', 'Next billing date <script>', 'Invoice date', 'Renewal date for storage', 'Token expires']) {
    check(parse({ rows: [{ label, value: '2026-12-16' }] }, { provider }).status, 'unknown')
  }
  check(parse({ rows: [...payload.rows, { label: 'Renews on', value: '2027-01-01' }] }, { provider }).status, 'unknown')
  check(parse({ html: '<script>Next billing date: 2026-12-16</script>' }, { provider }).status, 'unknown')
}
check(partitionFor('claude', 'a') === partitionFor('claude', 'a'), true)
check(partitionFor('claude', 'a') !== partitionFor('claude', 'b'), true)
check(partitionFor('claude', 'a') !== partitionFor('cursor', 'a'), true)
for (const url of ['http://claude.ai', 'https://claude.ai.evil.test', 'https://user:pw@claude.ai/', 'file:///x', 'https://claude.ai:444/']) check(allowedUrl('claude', url), false)
check(allowedUrl('claude', 'https://claude.ai/settings/billing'), true)
check(allowedUrl('claude', 'https://accounts.google.com/signin'), true)

// Native Electron mocked only at unavoidable OS boundary. Production gating runs.
const sessions = new Map(), windows = []
class Window extends EventEmitter {
  constructor(options) {
    super(); this.options = options; this.webContents = new EventEmitter()
    Object.assign(this.webContents, { setWindowOpenHandler: fn => { this.popup = fn }, getURL: () => this.url,
      executeJavaScriptInIsolatedWorld: async () => ({ identity: '', rows: [] }) })
    windows.push(this)
  }
  async loadURL(url) { this.url = url }
  destroy() { this.dead = true; this.emit('closed') }
  isDestroyed() { return !!this.dead }
}
const electron = { BrowserWindow: Window, session: { fromPartition: partition => {
  if (!sessions.has(partition)) sessions.set(partition, { webRequest: { onBeforeRequest: fn => { sessions.get(partition).request = fn } },
    async setProxy() {},
    setPermissionRequestHandler(fn) { this.permission = fn }, setPermissionCheckHandler(fn) { this.permissionCheck = fn },
    on(name, fn) { this[name] = fn } })
  return sessions.get(partition)
} } }
let permit = false
const proof = async () => permit ? { ok: true, ipv4Only: true, sameEgress: true, direct: true, blocked: false, iran: false, cc: 'DE', ip: '203.0.113.5', expiresAt: now + 1000 } : { geoOk: true }
const controller = createBilling({ electron, verifyContainment: proof, now: () => now })
const account = { provider: 'claude', accountId: 'local-1' }
check((await controller.open(account)).status, 'blocked')
check(windows.length, 0)
permit = true
check((await controller.open(account)).status, 'login_required')
const win = windows[0], sess = sessions.values().next().value
check(win.options.webPreferences.nodeIntegration, false)
check(win.options.webPreferences.contextIsolation, true)
check(win.options.webPreferences.sandbox, true)
check('preload' in win.options.webPreferences, false)
check(win.popup({ url: 'https://claude.ai/' }), { action: 'deny' })
check(sess.permissionCheck(), false)
let answer; sess.permission(null, 'camera', v => { answer = v }); check(answer, false)
let prevented = false; sess['will-download']({ preventDefault() { prevented = true } }); check(prevented, true)
await new Promise(resolve => sess.request({ url: 'https://evil.test/' }, v => { answer = v; resolve() })); check(answer.cancel, true)
let nav = false; win.webContents.emit('will-navigate', { preventDefault() { nav = true } }, 'https://evil.test/'); check(nav, true)
check((await controller.collect(account)).status, 'unknown')
const google = { provider: 'google', accountId: 'g1', expectedIdentity: 'person@example.test' }
await controller.open(google)
const googleWindow = windows.at(-1)
const element = (text, tag, visible = true) => ({ innerText: text, tagName: tag, getClientRects: () => visible ? [{}] : [] })
const row = (label, value, visible = true) => { const dt = element(label, 'DT', visible); dt.nextElementSibling = element(value, 'DD', visible); return dt }
let domRows = [row('Email', 'person@example.test'), row('Next billing date', '2026-12-16')]
googleWindow.webContents.executeJavaScriptInIsolatedWorld = async (world, [{ code }]) => world === 1999 && vm.runInNewContext(code, { document: { querySelectorAll: selector => selector === 'dt' ? domRows : [] }, getComputedStyle: () => ({ visibility: 'visible' }) })
check((await controller.collect(google)).status, 'unknown')
domRows.push(row('Renews on', '2027-01-01', false))
check((await controller.collect(google)).status, 'unknown')
domRows[0] = row('Email', 'other@example.test')
check((await controller.collect(google)).status, 'unknown')
domRows[0] = row('Email', 'person@example.test')
googleWindow.url = 'https://accounts.google.com/signin'
check((await controller.collect(google)).status, 'unknown')
googleWindow.url = 'https://one.google.com/settings'
googleWindow.webContents.executeJavaScriptInIsolatedWorld = async () => { googleWindow.url = 'https://one.google.com/other'; return { identity: 'person@example.test', rows: [{ label: 'Next billing date', value: '2026-12-16' }] } }
check((await controller.collect(google)).status, 'unknown')
assert.throws(() => { billing.PROVIDERS.claude.hosts.push('evil.test') }); checks++

check((await controller.open({ ...account, url: 'https://evil.test/' })).status, 'invalid')
permit = false
await new Promise(resolve => sess.request({ url: 'https://claude.ai/' }, v => { answer = v; resolve() })); check(answer.cancel, true)
check(win.dead, true)
check((await controller.collect(account)).status, 'blocked')
controller.closeAll()
console.log(`billing_regression: ${checks} assertions PASS (synthetic fixtures; real-page validation BLOCKED)`)
