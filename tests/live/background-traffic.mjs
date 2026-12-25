// Reports what an idle browser context sent and received by itself.
//
//   node background-traffic.mjs <samples file> <sidecar log> <report json>
//
// The samples are lines `<epoch ms> <rx bytes> <tx bytes>`: the counters of
// the sidecar container's network interface, read every few seconds while
// `kage selftest browser --idle-before` kept one context open and untouched.
// Everything that container sends goes to the persona's proxy, so between
// the moment the context opened and the moment the self-test asked for its
// first page, the counters hold Chrome's own traffic and nothing else:
// component updates, safe browsing lists, field trial data.
//
// The interface counts whole packets, so the figures include TCP and IP
// headers; a proxy provider bills a little less. This is a measurement, not
// a check of the figures: it exits 0 whatever they are, and also when the
// self-test never came to its pages. A log or samples that cannot be read
// are an error.
import { readFileSync } from "node:fs";

import { idleWindow } from "./sidecar-log.mjs";

const [samplesFile, logFile, reportFile] = process.argv.slice(2);
if (!samplesFile || !logFile || !reportFile) {
  console.error("usage: background-traffic.mjs <samples file> <sidecar log> <report json>");
  process.exit(2);
}

/** Ends with an error: there is something to measure, and it cannot be read. */
function unreadable(why) {
  console.error(`error: background traffic: ${why}`);
  process.exit(1);
}

const samples = readFileSync(samplesFile, "utf8")
  .split("\n")
  .map((line) => line.trim().split(/\s+/).map(Number))
  .filter((fields) => fields.length === 3 && fields.every(Number.isFinite))
  .map(([at, rx, tx]) => ({ at, rx, tx }));

let idle;
try {
  idle = idleWindow(readFileSync(logFile, "utf8"), readFileSync(reportFile, "utf8"));
} catch (error) {
  unreadable(error.message);
}
if (idle === null) {
  console.log("    background traffic: not measured (the self-test did not come to its pages)");
  process.exit(0);
}

const inside = samples.filter((sample) => sample.at >= idle.opened && sample.at <= idle.asked);
if (inside.length < 3) {
  // They are taken every five seconds: only a short window has so few.
  if (idle.asked - idle.opened >= 60_000) {
    unreadable(`${samples.length} samples could be read, ${inside.length} of them from the idle window`);
  }
  console.log("    background traffic: not measured (the idle window was too short)");
  process.exit(0);
}

const first = inside[0];
const last = inside.at(-1);
if (first.at - idle.opened > 30_000 || idle.asked - last.at > 30_000) {
  unreadable("the samples do not cover the idle window from its beginning to its end");
}
const seconds = (last.at - first.at) / 1000;
const total = (sample) => sample.rx + sample.tx;
const bytes = total(last) - total(first);
/** Bytes between the first sample and the last one taken within `ms` of it. */
const until = (ms) => {
  const sample = inside.findLast((candidate) => candidate.at - first.at <= ms) ?? first;
  return { bytes: total(sample) - total(first), seconds: (sample.at - first.at) / 1000 };
};

// A browser that has just started fetches more than one that has been
// open for a while, so the start and the rest are told apart.
const START_MS = 120_000;
const start = until(START_MS);
const rest = { bytes: bytes - start.bytes, seconds: seconds - start.seconds };
const perHour = (part) => (part.seconds > 0 ? Math.round((part.bytes / part.seconds) * 3600) : 0);
const kb = (count) => `${(count / 1000).toFixed(1)} kB`;

console.log(`    background traffic of one idle context, ${Math.round(seconds)} s after it opened:`);
console.log(`      received ${kb(last.rx - first.rx)}, sent ${kb(last.tx - first.tx)}, together ${kb(bytes)}`);
console.log(`      the first ${Math.round(start.seconds)} s (the browser has just started): ${kb(start.bytes)}`);
if (rest.seconds >= 60) {
  console.log(
    `      the ${Math.round(rest.seconds)} s after that: ${kb(rest.bytes)}, which is ${kb(perHour(rest))} per hour`,
  );
  console.log(
    `      one persona-hour that starts with a browser start: about ${kb(start.bytes + Math.round((perHour(rest) * (3600 - start.seconds)) / 3600))}`,
  );
}
const minutes = [];
for (let minute = 1; (minute - 1) * 60_000 < last.at - first.at; minute += 1) {
  minutes.push(until(minute * 60_000).bytes - until((minute - 1) * 60_000).bytes);
}
console.log(`      per minute: ${minutes.map(kb).join(", ")}`);
