// Regression for app/src/tabIp.js: the docked tab must never print a full
// IPv6 address -- it ran off the 66px strip. Run: node tests/tab_ip_regression.mjs
import { tabIpParts } from '../app/src/tabIp.js'

let pass = 0, fail = 0
const eq = (got, want, name) => {
  const ok = JSON.stringify(got) === JSON.stringify(want); ok ? pass++ : fail++
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${ok ? '' : `  got ${JSON.stringify(got)} want ${JSON.stringify(want)}`}`)
}

eq(tabIpParts('78.129.155.92'), { parts: ['78', '129', '155', '92'], sep: '.' }, 'IPv4 split on dots')
eq(tabIpParts('2a02:4540:a1:3790:cd15:7f7b:26be:bcd7'),
  { parts: ['2a02', '4540', '…', 'bcd7'], sep: ':' }, 'full IPv6 shortened to 4 short lines')
eq(tabIpParts('2001:db8::1'), { parts: ['2001', 'db8', '1'], sep: ':' }, 'short IPv6 kept whole')
eq(tabIpParts('2001:db8:85a3::8a2e:370:7334'),
  { parts: ['2001', 'db8', '…', '7334'], sep: ':' }, 'compressed long IPv6 shortened')
eq(tabIpParts('::ffff:10.0.0.1'), { parts: ['10', '0', '0', '1'], sep: '.' }, 'IPv4-mapped shows the IPv4')
eq(tabIpParts('…'), { parts: ['…'], sep: '' }, 'placeholder untouched')

for (const ip of ['2a02:4540:a1:3790:cd15:7f7b:26be:bcd7', 'fe80:1234:5678:9abc:def0:1234:5678:9abc', '255.255.255.255']) {
  const { parts, sep } = tabIpParts(ip)
  eq(parts.every((p) => p.length <= 4), true, `every line <= 4 chars: ${ip}`)
  eq(parts.join(sep).length <= 16, true, `row text <= 16 chars: ${ip}`)
}

console.log(`\n${pass} passed, ${fail} failed`)
process.exit(fail ? 1 : 0)
