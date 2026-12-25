// Lists the hosts an idle Chrome asked for by itself, from its NetLog
// (`--log-net-log`, written by the measurement image of the live check).
//
//   node netlog-hosts.mjs <netlog file> <sidecar log> <report json>
//
// The window is the one background-traffic.mjs measures: from the moment
// the sidecar opened the context to the moment the self-test asked for its
// first page. Only host names are printed, with how many requests went to
// each; never a path, a query or an address, and the proxy's own address
// is not a request's host. A NetLog Chrome had no time to finish (it ends
// with an event and a comma) is read up to its last whole event. This is a
// measurement, not a check of the hosts: it exits 0 whatever they are, and
// also when the self-test never came to its pages. A log or a NetLog that
// cannot be read is an error.
import { readFileSync } from 'node:fs';

import { idleWindow } from './sidecar-log.mjs';

const [netlogFile, logFile, reportFile] = process.argv.slice(2);
if (!netlogFile || !logFile || !reportFile) {
  console.error('usage: netlog-hosts.mjs <netlog file> <sidecar log> <report json>');
  process.exit(2);
}

function parseNetlog(text) {
  try {
    return JSON.parse(text);
  } catch {
    const end = text.lastIndexOf('},');
    if (end < 0) return null;
    try {
      return JSON.parse(`${text.slice(0, end + 1)}]}`);
    } catch {
      return null;
    }
  }
}

/** Ends with an error: there is something to measure, and it cannot be read. */
function unreadable(why) {
  console.error(`error: hosts: ${why}`);
  process.exit(1);
}

let idle;
try {
  idle = idleWindow(readFileSync(logFile, 'utf8'), readFileSync(reportFile, 'utf8'));
} catch (error) {
  unreadable(error.message);
}
if (idle === null) {
  console.log('    hosts: not measured (the self-test did not come to its pages)');
  process.exit(0);
}
const { opened, asked } = idle;

let netlog = null;
try {
  netlog = parseNetlog(readFileSync(netlogFile, 'utf8'));
} catch {
  netlog = null;
}
const isRequest = (url) => typeof url === 'string' && /^(https?|wss?):\/\//.test(url);
const offset = Number(netlog?.constants?.timeTickOffset ?? NaN);
// The pages of the self-test are in it, whatever the idle window holds.
if (!Number.isFinite(offset) || !Array.isArray(netlog.events) || !netlog.events.some((event) => isRequest(event?.params?.url))) {
  unreadable('the NetLog cannot be read: it names no clock, or no request at all');
}
const address = /^(\d{1,3}(\.\d{1,3}){3}|\[[0-9a-f:.]+\])$/i;
const inside = new Map();
let addresses = 0;
let requests = 0;
for (const event of netlog.events) {
  const url = event?.params?.url;
  if (!isRequest(url)) continue;
  const at = Number(event.time) + offset;
  if (Number.isNaN(at)) unreadable('the NetLog cannot be read: a request in it has no time');
  if (at < opened || at > asked) continue;
  let host;
  try {
    host = new URL(url).hostname;
  } catch {
    continue;
  }
  // One request is logged by several events with its URL; a source id counts once.
  const key = `${host} ${event.source?.id ?? ''}`;
  if (inside.has(key)) continue;
  inside.set(key, host);
  requests += 1;
  if (address.test(host)) addresses += 1;
}
const counts = new Map();
for (const host of inside.values()) {
  if (address.test(host)) continue;
  counts.set(host, (counts.get(host) ?? 0) + 1);
}
const listed = [...counts.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
console.log(
  `    hosts asked for in the idle window (${Math.round((asked - opened) / 1000)} s): ${requests} requests, ${listed.length} hosts${addresses > 0 ? `, ${addresses} to an address (not shown)` : ''}`,
);
for (const [host, count] of listed) console.log(`      ${host} ${count}`);
