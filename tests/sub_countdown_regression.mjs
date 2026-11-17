// Regression for app/src/subCountdown.js: the AI Usage detail's per-account
// plan countdown. Run: node tests/sub_countdown_regression.mjs
import { calendarParts, formatParts, countdownTier, subCountdown } from '../app/src/subCountdown.js'

let pass = 0, fail = 0
const eq = (got, want, name) => {
  const ok = JSON.stringify(got) === JSON.stringify(want); ok ? pass++ : fail++
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${ok ? '' : `  got ${JSON.stringify(got)} want ${JSON.stringify(want)}`}`)
}
const H = 3600000
const now = new Date(2026, 0, 31, 0, 0, 0).getTime()
const sec = (ms) => ms / 1000

// unknown: never invent a date
for (const [sub, name] of [
  [null, 'null subscription'], [undefined, 'missing subscription'],
  [{ status: 'unknown', event: null, at: null, source: 'api', note: 'no plan field' }, 'status unknown'],
  [{ status: 'known', checked_at: sec(now), event: 'ends', at: NaN, source: 'api' }, 'NaN at'],
  [{ status: 'known', checked_at: sec(now), event: 'ends', at: null, source: 'api' }, 'null at'],
  [{ status: 'known', checked_at: sec(now), event: 'ends', at: Infinity }, 'infinite at'],
  [{ status: 'known', checked_at: sec(now), event: 'ends', at: 1e30 }, 'date out of range'],
  [{ status: 'known', checked_at: sec(now), event: 'ends', at: '1234' }, 'non-number at'],
  [{ status: 'unknown', event: 'ends', at: sec(now + 5 * H), source: 'api' }, 'unknown status with a date'],
]) eq(subCountdown(sub, now).kind, 'unknown', `${name} -> unknown`)
eq(subCountdown(null, now).text, 'Plan end date: unknown', 'unknown text')
eq(subCountdown({ status: 'unknown', note: 'no plan field', source: 'api' }, now).tip.includes('no plan field'), true, 'unknown tip carries note')

// calendar months, not 30-day months
eq(calendarParts(now, new Date(2026, 2, 1).getTime()), { mo: 1, d: 1, h: 0, m: 0, s: 0 }, 'Jan 31 -> Mar 1 = 1mo 1d (Feb clamped)')
eq(calendarParts(new Date(2026, 1, 1).getTime(), new Date(2026, 2, 1).getTime()), { mo: 1, d: 0, h: 0, m: 0, s: 0 }, 'Feb 1 -> Mar 1 = 1mo (28 days)')
eq(calendarParts(new Date(2026, 3, 1).getTime(), new Date(2026, 3, 30).getTime()), { mo: 0, d: 29, h: 0, m: 0, s: 0 }, 'Apr 1 -> Apr 30 = 29d, not 1mo')
eq(calendarParts(new Date(2026, 3, 1).getTime(), new Date(2026, 4, 1).getTime()), { mo: 1, d: 0, h: 0, m: 0, s: 0 }, 'Apr 1 -> May 1 = 1mo (30 days)')
eq(calendarParts(new Date(2026, 0, 15, 10).getTime(), new Date(2026, 3, 19, 13, 12, 9).getTime()),
  { mo: 3, d: 4, h: 3, m: 12, s: 9 }, 'multi-month remainder in d/h/m/s')

// formatting
eq(formatParts({ mo: 1, d: 4, h: 3, m: 12, s: 9 }), '1mo 4d 03:12:09', 'full format')
eq(formatParts({ mo: 0, d: 4, h: 3, m: 12, s: 9 }), '4d 03:12:09', 'zero months dropped')
eq(formatParts({ mo: 0, d: 0, h: 0, m: 5, s: 7 }), '00:05:07', 'zero months+days dropped, hms padded')
eq(formatParts({ mo: 2, d: 0, h: 1, m: 0, s: 0 }), '2mo 0d 01:00:00', 'inner zero day kept')

// colour tiers
eq(countdownTier(72 * H), 'neutral', '>=72h neutral')
eq(countdownTier(72 * H - 1000), 'amber', '<72h amber')
eq(countdownTier(24 * H), 'amber', '24h amber')
eq(countdownTier(24 * H - 1000), 'red', '<24h red')

// labels and past targets
const at = (ms) => sec(now + ms)
eq(subCountdown({ status: 'known', checked_at: sec(now), event: 'ends', at: at(5 * H), source: 'api' }, now).label, 'Plan ends in', 'ends label')
eq(subCountdown({ status: 'known', checked_at: sec(now), event: 'renews', at: at(5 * H), source: 'api' }, now).label, 'Renews in', 'renews label')
eq(subCountdown({ status: 'known', checked_at: sec(now), event: 'period_end', at: at(5 * H), source: 'api' }, now).label, 'Billing period ends in', 'period_end label')
const live = subCountdown({ status: 'known', checked_at: sec(now), event: 'ends', at: at(5 * H + 61000), source: 'api' }, now)
eq([live.kind, live.text, live.tier], ['live', '05:01:01', 'red'], 'live countdown text + tier')
eq(live.tip.includes('api'), true, 'live tip carries source')
eq(subCountdown({ status: 'known', checked_at: sec(now), event: 'ends', at: at(5 * H + 61000) }, now + 1000).text, '05:01:00', 'next second decrements countdown')
eq(subCountdown({ status: 'known', checked_at: sec(now), event: 'ends', at: at(-1000), source: 'api' }, now).text, 'Plan ended', 'ends past')
eq(subCountdown({ status: 'known', checked_at: sec(now), event: 'renews', at: at(-1000), source: 'api' }, now).text, 'Renewal due', 'renews past')
eq(subCountdown({ status: 'known', checked_at: sec(now), event: 'period_end', at: at(0), source: 'api' }, now).text, 'Period ended', 'period_end at now')
eq(subCountdown({ status: 'known', checked_at: sec(now), event: 'ends', at: at(-1000) }, now).kind, 'past', 'past kind (no ticking)')


// S4: retained facts stay useful, but cannot masquerade as current verification.
const subscription = { status: 'known', event: 'renews', at: at(48 * H), source: 'api', checked_at: sec(now) }
const fresh = subCountdown(subscription, now)
eq(fresh.label, 'Renews in', 'fresh verification keeps normal label')
eq(fresh.tip.includes('Checked') || fresh.tip.includes('never verified'), false, 'fresh tooltip stays normal')
for (const [change, name] of [
  [{ stale: true }, 'explicit stale'],
  [{ checked_at: sec(now - 24 * H - 1000) }, 'older than 24h'],
  [{ checked_at: null }, 'null checked_at'],
]) {
  const sub = { ...subscription, ...change }
  const view = subCountdown(sub, now)
  eq(view.label, 'Last known: Renews in', `${name} qualifies label`)
  eq([view.kind, view.text, view.tier], [fresh.kind, fresh.text, fresh.tier], `${name} preserves countdown and colour`)
  const checked = sub.checked_at === null ? 'never verified' : `Checked ${new Date(sub.checked_at * 1000).toLocaleString()}`
  eq(view.tip.includes(checked), true, `${name} tooltip verification`)
}
eq(subCountdown({ ...subscription, checked_at: sec(now - 24 * H) }, now).label, 'Renews in', 'exactly 24h still fresh')
eq(subCountdown(subscription, now + 24 * H + 1).label, 'Last known: Renews in', 'ticking clock ages verification without new payload')
eq(subCountdown({ ...subscription, stale: true, at: at(-1000) }, now).text, 'Last known: Renewal due', 'past retained date also qualified')
eq(subCountdown({ ...subscription, checked_at: undefined }, now).tip.includes('never verified'), true, 'missing verification never invents epoch date')

// Freshness notes: exercise the real plain function / JSX title expression.
const { readFileSync } = await import('node:fs')
const { usageWindows } = await import('../app/src/usageWindows.js')
const app = readFileSync(new URL('../app/src/App.jsx', import.meta.url), 'utf8')
const grab = (head) => {
  const i = app.indexOf(head)
  return app.slice(i, app.indexOf('\n}\n', i) + 2)
}
const reading = new Function('usageWindows', `${grab('function miniAiReading(')}; return miniAiReading`)(usageWindows)
const read = (row) => reading({}, { row, provider: 'codex', siblings: 2 })
eq(read({ usage: { sess_pct: 0 }, stale: true }).note, 'awaiting refresh', 'stale zero usage awaiting refresh, not no reading')
eq(read({ usage: {} }).note, 'no reading yet', 'empty usage still no reading')
eq(read({}).note, 'no reading yet', 'missing usage still no reading')
eq(read({ usage: { sess_pct: 20 }, stale: true, error: 'offline' }).note, 'offline', 'error reason wins')
eq(read({ usage: { sess_pct: 20 }, needs_login: true }).note, 'login expired', 'login reason wins')
const ring = readFileSync(new URL('../app/src/components/Ring.jsx', import.meta.url), 'utf8')
const titleExpr = ring.slice(ring.indexOf('title={has') + 7, ring.indexOf('\n    >', ring.indexOf('title={has'))).trim().slice(0, -1)
const title = new Function('has', 'label', 'pct', 'reset', 'stale', 'note', `return (${titleExpr})`)
eq(title(true, 'Test', 25, null, true, 'no reading yet'), 'Test · 25% · last known', 'finite stale ring rejects no-reading reason')
eq(title(true, 'Test', 25, null, true, undefined), 'Test · 25% · last known', 'finite stale ring no undefined reason')
eq(title(true, 'Test', 25, null, true, 'offline'), 'Test · 25% · last known (offline)', 'finite stale ring keeps real reason')
eq(title(false, 'Test', 0, null, false, undefined), 'Test · no reading yet', 'missing ring retains no-reading text')

console.log(`\n${pass} passed, ${fail} failed`)
process.exit(fail ? 1 : 0)
