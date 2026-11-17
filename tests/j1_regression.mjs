import assert from 'node:assert/strict'
import { subCountdown } from '../app/src/subCountdown.js'
const now = Date.parse('2026-11-16T12:00:00Z')
const v = subCountdown({status:'unknown', at:null, day:{date:'2026-12-16',event:'renews'}, checked_at:now/1000},now)
assert.equal(v.kind, 'day')
assert.equal(v.text, 'Renews on 2026-12-16 (day precision)')
assert.equal(subCountdown({status:'unknown',day:{date:'2026-02-30',event:'renews'}},now).kind,'unknown')
import { createRequire } from 'node:module'
const require = createRequire(import.meta.url)
const { createBilling, billingAccount } = require('../app/electron/billing.js')
let requests = 0, cancelled
const sess = { webRequest: { onBeforeRequest(fn) { sess.req = fn } }, setPermissionRequestHandler() {}, setPermissionCheckHandler() {}, on() {}, setProxy: async () => {}, clearStorageData: async () => {} }
class Win { constructor() { this.webContents = { setWindowOpenHandler() {}, on() {} } } on() {} async loadURL() { requests++ } isDestroyed() { return false } destroy() {} }
const proofs = [{ ok: true, geoOk: true }, { ok: true, ipv4Only: true, sameEgress: true, direct: true, blocked: false, iran: false, cc: 'DE', ip: '203.0.113.9', expiresAt: now + 1000 }]
let proof = proofs[0]
const c = createBilling({ electron: { BrowserWindow: Win, session: { fromPartition: () => sess } }, verifyContainment: async () => proof, now: () => now })
assert.equal((await c.open({ provider: 'claude', accountId: 'a1' })).status, 'blocked')
assert.equal(requests, 0)
proof = proofs[1]
assert.equal((await c.open({ provider: 'claude', accountId: 'a1' })).status, 'login_required')
proof = { ...proofs[1], cc: 'IR' }
await new Promise(done => sess.req({ url: 'https://claude.ai/x' }, v => { cancelled = v.cancel; done() }))
assert.equal(cancelled, true)
// main-process account source: renderer id only, provider/identity from sidecar rows
const rows = new Map([['a1', { id: 'a1', provider: 'claude', billing_identity: 'p@example.test' }]])
assert.deepEqual(billingAccount(rows, 'a1'), { provider: 'claude', accountId: 'a1', expectedIdentity: 'p@example.test' })
assert.equal(billingAccount(rows, 'missing'), null)
assert.equal(billingAccount(new Map([['x', { id: 'x', provider: 'codex' }]]), 'x'), null)
import { readFileSync } from 'node:fs'
const main = readFileSync(new URL('../app/electron/main.js', import.meta.url), 'utf8')
assert.match(main, /billingAccount\(billingRows, id\)/)
assert.doesNotMatch(main, /billingAccount\([^)]*cmd\./)
assert.match(main, /sameEgress: false/)
console.log('j1_regression: 13 assertions PASS')
