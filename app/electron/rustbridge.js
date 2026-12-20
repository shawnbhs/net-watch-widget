// Electron -> Rust migration helpers (node-only, testable with plain `node`).
const fs = require('node:fs')
const path = require('node:path')
const https = require('node:https')

const SNOOZE_MS = 7 * 24 * 3600 * 1000

/** JSON written to export-for-rust.json. Inputs are the raw localStorage strings. */
function buildExport(miniAi, pets, now = new Date()) {
  const parse = (v) => { try { return v == null ? null : JSON.parse(v) } catch { return null } }
  return { version: 1, exportedAt: now.toISOString(), miniAi: parse(miniAi), pets: parse(pets) }
}

/** Atomic write: temp file in the same dir, then rename. */
function writeExport(file, obj) {
  fs.mkdirSync(path.dirname(file), { recursive: true })
  const tmp = `${file}.${process.pid}.tmp`
  fs.writeFileSync(tmp, JSON.stringify(obj, null, 2))
  fs.renameSync(tmp, file)
}

/** Epoch ms until which "Later" hides the banner. */
const snoozeUntil = (nowMs = Date.now()) => nowMs + SNOOZE_MS

/** state = { laterUntil?: number }. */
const shouldShowBanner = (state, nowMs = Date.now()) =>
  !(state && Number(state.laterUntil) > nowMs)

const HOSTS = new Set(['github.com', 'objects.githubusercontent.com', 'release-assets.githubusercontent.com'])
const MAX_BYTES = 300 * 1024 * 1024
const MAX_EXPORT = 1024 * 1024

/** Fresh private dir + random installer name: <tmp>/nwdl-XXXXXX/NetWatch-Setup-<rand>.exe */
function tempInstallerPath(baseDir) {
  const dir = fs.mkdtempSync(path.join(baseDir, 'nwdl-'))
  const rnd = require('node:crypto').randomBytes(6).toString('hex')
  return path.join(dir, `NetWatch-Setup-${rnd}.exe`)
}

/** Download url to dest. Every hop: https + host in HOSTS, no creds/port. Cap MAX_BYTES (header + stream),
 *  response must complete, byte count must equal Content-Length. Resolves size; deletes dest on failure. */
function download(url, dest, { hops = 5, get = https.get, maxBytes = MAX_BYTES } = {}) {
  return new Promise((resolve, reject) => {
    let u
    try { u = new URL(url) } catch { return reject(new Error('bad url')) }
    if (u.protocol !== 'https:') return reject(new Error('https only'))
    if (!HOSTS.has(u.hostname) || u.username || u.password || u.port) return reject(new Error('host not allowed'))
    const fail = (e) => { try { fs.rmSync(dest, { force: true }) } catch { /* best effort */ } reject(e) }
    get(u, (res) => {
      if ([301, 302, 303, 307, 308].includes(res.statusCode) && res.headers.location) {
        res.resume()
        if (hops <= 0) return reject(new Error('too many redirects'))
        let next
        try { next = new URL(res.headers.location, u).href } catch { return reject(new Error('bad redirect')) }
        return download(next, dest, { hops: hops - 1, get, maxBytes }).then(resolve, reject)
      }
      if (res.statusCode !== 200) { res.resume(); return reject(new Error(`http ${res.statusCode}`)) }
      const cl = res.headers['content-length']
      const want = cl == null ? null : Number(cl)
      if (want != null && (!Number.isFinite(want) || want < 0)) { res.resume(); return reject(new Error('bad content-length')) }
      if (want != null && want > maxBytes) { res.resume(); return reject(new Error('too large')) }
      const out = fs.createWriteStream(dest, { flags: 'wx' })
      let got = 0, over = false
      res.on('data', (c) => {
        got += c.length
        if (got > maxBytes && !over) { over = true; res.destroy(); out.destroy(); fail(new Error('too large')) }
      })
      res.pipe(out)
      out.on('finish', () => {
        if (over) return
        if (!res.complete) return fail(new Error('incomplete download'))
        if (want != null && got !== want) return fail(new Error('content-length mismatch'))
        got > 0 ? resolve(got) : fail(new Error('empty download'))
      })
      out.on('error', fail)
      res.on('error', fail)
      res.on('aborted', () => { if (!over) fail(new Error('incomplete download')) })
    }).on('error', reject)
  })
}

module.exports = { SNOOZE_MS, buildExport, writeExport, snoozeUntil, shouldShowBanner, download, tempInstallerPath, HOSTS, MAX_BYTES, MAX_EXPORT }
