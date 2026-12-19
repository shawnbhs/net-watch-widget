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

/** Download url (https only, <=5 redirects) to dest; resolves byte size; rejects if 0. */
function download(url, dest, hops = 5) {
  return new Promise((resolve, reject) => {
    const u = new URL(url)
    if (u.protocol !== 'https:') return reject(new Error('https only'))
    https.get(u, (res) => {
      if ([301, 302, 303, 307, 308].includes(res.statusCode) && res.headers.location) {
        res.resume()
        if (hops <= 0) return reject(new Error('too many redirects'))
        return download(new URL(res.headers.location, u).href, dest, hops - 1).then(resolve, reject)
      }
      if (res.statusCode !== 200) { res.resume(); return reject(new Error(`http ${res.statusCode}`)) }
      const out = fs.createWriteStream(dest)
      res.pipe(out)
      out.on('finish', () => {
        const size = fs.statSync(dest).size
        size > 0 ? resolve(size) : reject(new Error('empty download'))
      })
      out.on('error', reject)
      res.on('error', reject)
    }).on('error', reject)
  })
}

module.exports = { SNOOZE_MS, buildExport, writeExport, snoozeUntil, shouldShowBanner, download }
