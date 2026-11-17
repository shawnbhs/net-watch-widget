// The AI Usage detail's per-account plan countdown.
//
// `account.subscription` is { status, event, at (UNIX s), source, note,
// checked_at (UNIX s), stale } or missing. A date is shown only when status is 'known' and `at` is finite;
// anything else says "unknown" rather than guess. Months are calendar months
// (Jan 31 + 1mo clamps to Feb 28), never 30-day blocks. This is the plan, not
// the token lifetime that expiryLabel() reports. A retained or unverified date
// stays visible but is labelled last known, with its check time in the tip.

const LIVE = { ends: 'Plan ends in', renews: 'Renews in', period_end: 'Billing period ends in' }
const PAST = { ends: 'Plan ended', renews: 'Renewal due', period_end: 'Period ended' }
const H = 3600000
const LAST = 'Last known: '

/** `start` plus `k` calendar months, day clamped to the target month's length. */
function addMonths(start, k) {
  const d = new Date(start)
  const day = d.getDate()
  d.setDate(1)
  d.setMonth(d.getMonth() + k)
  const last = new Date(d.getFullYear(), d.getMonth() + 1, 0).getDate()
  d.setDate(Math.min(day, last))
  return d.getTime()
}

/** Whole calendar months from `now` to `target`, then the rest in d/h/m/s. */
export function calendarParts(now, target) {
  const start = new Date(now), end = new Date(target)
  let mo = Math.max(0, (end.getFullYear() - start.getFullYear()) * 12 + end.getMonth() - start.getMonth())
  if (mo && addMonths(now, mo) > target) mo--
  let rest = Math.max(0, Math.floor((target - addMonths(now, mo)) / 1000))
  const d = Math.floor(rest / 86400); rest -= d * 86400
  const h = Math.floor(rest / 3600); rest -= h * 3600
  const m = Math.floor(rest / 60)
  return { mo, d, h, m, s: rest - m * 60 }
}

const pad = (n) => String(n).padStart(2, '0')

/** `1mo 4d 03:12:09`; leading zero mo/d units dropped, h:m:s always padded. */
export function formatParts({ mo, d, h, m, s }) {
  const head = mo ? `${mo}mo ${d}d ` : d ? `${d}d ` : ''
  return `${head}${pad(h)}:${pad(m)}:${pad(s)}`
}

/** 'red' under 24 h, 'amber' under 72 h, else 'neutral'. */
export function countdownTier(leftMs) {
  return leftMs < 24 * H ? 'red' : leftMs < 72 * H ? 'amber' : 'neutral'
}

/** { kind: 'unknown'|'past'|'live', label, text, tier, tip } for `now` (ms). */
export function subCountdown(sub, now) {
  // Day evidence is a calendar date, never midnight invented as an instant.
  const day = sub?.day
  if (day && typeof day.date === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(day.date) && LIVE[day.event]) {
    const date = new Date(day.date + 'T00:00:00Z')
    if (Number.isFinite(date.getTime()) && date.toISOString().slice(0, 10) === day.date) {
      const old = sub.stale === true || !Number.isFinite(sub.checked_at) || now - sub.checked_at * 1000 > 24 * H
      return { kind: 'day', label: '', text: `${old ? LAST : ''}${day.event === 'renews' ? 'Renews on' : day.event === 'ends' ? 'Plan ends on' : 'Billing period ends on'} ${day.date} (day precision)`, tier: 'neutral', tip: sub.source || 'Provider reports date only; time unknown' }
    }
  }
  const at = sub?.at
  if (!sub || sub.status !== 'known' || !Number.isFinite(at) || !Number.isFinite(new Date(at * 1000).getTime()) || !LIVE[sub.event]) {
    const why = [sub?.note, sub?.source].filter(Boolean).join(' · ')
    return { kind: 'unknown', label: '', text: 'Plan end date: unknown', tier: 'neutral', tip: why || 'No plan date reported' }
  }
  const target = at * 1000
  const checked = Number.isFinite(sub.checked_at) ? sub.checked_at * 1000 : null
  const old = sub.stale === true || checked === null || now - checked > 24 * H
  const verified = checked === null ? 'never verified' : `Checked ${new Date(checked).toLocaleString()}`
  const tip = `${new Date(target).toLocaleString()}${sub.source ? ` · ${sub.source}` : ''}${old ? ` · ${verified}` : ''}`
  const prefix = old ? LAST : ''
  const left = target - now
  if (left <= 0) return { kind: 'past', label: '', text: prefix + PAST[sub.event], tier: 'red', tip }
  return { kind: 'live', label: prefix + LIVE[sub.event], text: formatParts(calendarParts(now, target)), tier: countdownTier(left), tip }
}
