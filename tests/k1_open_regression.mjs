// Offline K1: run actual main-process open branch, no Electron or browser.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import vm from 'node:vm'
const source = readFileSync(new URL('../app/electron/main.js', import.meta.url), 'utf8')
const constants = source.match(/^const OPEN_(?:SCHEMES|HOSTS) = .*$/m)?.[0]
assert.ok(constants, 'open policy constant exists')
const start = source.indexOf("  if (cmd?.cmd === 'open'")
const end = source.indexOf('  // Every verb is rebuilt', start)
assert.ok(start >= 0 && end > start, 'actual IPC open branch found')
const opened = [], logs = [], forwarded = []
const context = vm.createContext({ URL, Set, shell: { openExternal: u => opened.push(u) },
  trace: (...a) => logs.push(a), forwarded })
vm.runInContext(`${constants}
function command(cmd) {${source.slice(start, end)}
forwarded.push(cmd) }`, context)
const command = c => context.command({ cmd: 'open', url: c })
for (const host of ['bgpview.io', 'ipqualityscore.com', 'scamalytics.com', 'bgp.he.net', 'ping.pe']) {
  command(`https://${host}/ip/1.1.1.1#map`)
  command(`https://${host}:443/ip/1.1.1.1`)
}
assert.equal(opened.length, 10, 'lookup HTTPS + default 443 accepted')
const rejected = [
  'https://claude.ai/?token=DO_NOT_LOG', 'https://bgpview.io.evil.test/',
  'https://evilbgpview.io/', 'https://sub.bgpview.io/', 'http://bgpview.io/',
  'https://bgpview.io:444/', 'https://user:DO_NOT_LOG@bgpview.io/',
  'https://bgpview.io@evil.test/', 'https://bgpview.io./', 'file:///etc/passwd',
  'javascript:alert(1)', 'ms-msdt:DO_NOT_LOG', '//bgpview.io/', '', null,
  undefined, 7, { toString() { throw Error('must not coerce') } },
  'https://[::1]/', 'https://127.0.0.1/', 'not a URL DO_NOT_LOG',
]
for (const url of rejected) {
  const before = opened.length
  command(url)
  assert.equal(opened.length, before, `refuse unsupported target type ${typeof url}`)
}
assert.equal(forwarded.length, 0, 'open never falls through to sidecar')
assert.ok(!JSON.stringify(logs).includes('DO_NOT_LOG'), 'rejected payload never logged')
console.log('PASS K1 open: 10 accepted, 21 rejected; no fallback or raw URL log')
