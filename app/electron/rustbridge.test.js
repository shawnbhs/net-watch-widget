const assert = require('node:assert')
const os = require('node:os'), path = require('node:path'), fs = require('node:fs')
const b = require('./rustbridge')
const e = b.buildExport('["a"]', '{"x":1}', new Date(0))
assert.deepStrictEqual(e, { version: 1, exportedAt: '1970-01-01T00:00:00.000Z', miniAi: ['a'], pets: { x: 1 } })
assert.strictEqual(b.buildExport(null, '{bad', new Date(0)).pets, null)
const f = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'nwb-')), 'sub', 'x.json')
b.writeExport(f, e)
assert.deepStrictEqual(JSON.parse(fs.readFileSync(f, 'utf8')), e)
assert.deepStrictEqual(fs.readdirSync(path.dirname(f)), ['x.json'])
assert.strictEqual(b.snoozeUntil(1000), 1000 + 7 * 86400000)
assert.strictEqual(b.shouldShowBanner({ laterUntil: 2000 }, 1000), false)
assert.strictEqual(b.shouldShowBanner({ laterUntil: 2000 }, 2000), true)
assert.strictEqual(b.shouldShowBanner(null, 1), true)
const { Readable } = require('node:stream')
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nwd-'))
const P = 'https://github.com/o/r/releases/latest/download/x.exe'
// fake https.get: routes[url] = {status, headers, body: Buffer[], complete}
const fake = (routes, seen = []) => (u, cb) => {
  seen.push(u.href)
  const r = routes[u.href]
  const res = Readable.from(r.body || [])
  res.statusCode = r.status ?? 200
  res.headers = r.headers || {}
  res.complete = r.complete ?? true
  setImmediate(() => cb(res))
  return { on() { return this } }
}
const rej = (p, re) => p.then(() => assert.fail('should reject: ' + re), (er) => assert.match(er.message, re))
const buf = (n) => [Buffer.alloc(n, 1)]
;(async () => {
  await rej(b.download('http://github.com/y', path.join(dir, 'a')), /https only/)
  await rej(b.download('https://evil.example/y', path.join(dir, 'a')), /host not allowed/)
  await rej(b.download('https://github.com:8443/y', path.join(dir, 'a')), /host not allowed/)
  // redirect to a foreign host / http is refused
  await rej(b.download(P, path.join(dir, 'a'), { get: fake({ [P]: { status: 302, headers: { location: 'https://evil.example/z' } } }) }), /host not allowed/)
  await rej(b.download(P, path.join(dir, 'a'), { get: fake({ [P]: { status: 302, headers: { location: 'http://github.com/z' } } }) }), /https only/)
  // allowed redirect + ok download
  const R = 'https://objects.githubusercontent.com/z'
  const d1 = path.join(dir, 'ok.exe')
  assert.strictEqual(await b.download(P, d1, { get: fake({ [P]: { status: 302, headers: { location: R } }, [R]: { headers: { 'content-length': '10' }, body: buf(10) } }) }), 10)
  // size cap: header and streamed
  await rej(b.download(P, path.join(dir, 'b'), { maxBytes: 5, get: fake({ [P]: { headers: { 'content-length': '10' }, body: buf(10) } }) }), /too large/)
  const d2 = path.join(dir, 'c')
  await rej(b.download(P, d2, { maxBytes: 5, get: fake({ [P]: { body: buf(10) } }) }), /too large/)
  assert.ok(!fs.existsSync(d2), 'partial file removed')
  // incomplete + content-length mismatch + empty
  await rej(b.download(P, path.join(dir, 'd'), { get: fake({ [P]: { body: buf(4), complete: false } }) }), /incomplete/)
  await rej(b.download(P, path.join(dir, 'e'), { get: fake({ [P]: { headers: { 'content-length': '9' }, body: buf(4) } }) }), /content-length mismatch/)
  await rej(b.download(P, path.join(dir, 'f'), { get: fake({ [P]: { body: [] } }) }), /empty/)
  // redirect loop
  await rej(b.download(P, path.join(dir, 'g'), { get: fake({ [P]: { status: 302, headers: { location: P } } }) }), /too many redirects/)
  // random temp name, fresh dir each call
  const t1 = b.tempInstallerPath(dir), t2 = b.tempInstallerPath(dir)
  assert.match(path.basename(t1), /^NetWatch-Setup-[0-9a-f]{12}\.exe$/)
  assert.notStrictEqual(t1, t2)
  assert.ok(fs.existsSync(path.dirname(t1)))
  assert.strictEqual(b.MAX_EXPORT, 1024 * 1024)
  console.log('ok')
})().catch((er) => { console.error(er); process.exit(1) })
