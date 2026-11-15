// How the docked tab prints the exit address.
//
// The tab is a 66px strip, stacked one piece per line in column mode. An IPv4
// fits (four <=3-digit octets). A full IPv6 is eight groups and ran straight
// off the strip, so it is cut to first two groups, an ellipsis and the last
// group. The full address stays in the tooltip and on copy.
// ponytail: fixed 2+…+1 cut; make it width-aware only if the tab gets wider modes.

/** { parts, sep } for display; `parts` joined by `sep` is the row text. */
export function tabIpParts(ip) {
  const text = String(ip ?? '')
  const mapped = text.match(/^::ffff:(\d+\.\d+\.\d+\.\d+)$/i)
  if (mapped) return { parts: mapped[1].split('.'), sep: '.' }
  if (!text.includes(':')) {
    return text.includes('.') ? { parts: text.split('.'), sep: '.' } : { parts: [text], sep: '' }
  }
  const groups = text.split(':').filter(Boolean)
  if (groups.length <= 4) return { parts: groups, sep: ':' }
  return { parts: [groups[0], groups[1], '…', groups[groups.length - 1]], sep: ':' }
}
