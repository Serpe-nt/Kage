// Picks the proxies and the two profiles of one live self-test run.
//
//   node pick-selftest-pair.mjs <proxy list json> <config check json> <day number>
//
// Prints lines of `<profile> <proxy id> <place> of <pool size> (<country>)`:
// the newest Chrome profile and the newest Firefox profile this build
// serves, each with the usable proxies to try in turn, the day's first. The
// day's pair moves through the pool by the day number, so that an echo run
// by someone else sees each address about once in (pool size / 2) runs. The
// others stand in for one that gets no connection
// (run-http-selftests.mjs): they are the pairs of the days before, because
// the ones after are the browser self-test's today (pick-browser-proxy.mjs).
import { readFileSync } from "node:fs";

const [listFile, configFile, dayText] = process.argv.slice(2);
if (!listFile || !configFile || !dayText) {
  console.error("usage: pick-selftest-pair.mjs <proxy list json> <config check json> <day number>");
  process.exit(2);
}

const day = Number(dayText);
if (!Number.isInteger(day) || day < 0) {
  console.error(`the day number ${JSON.stringify(dayText)} is not a non-negative integer`);
  process.exit(2);
}

// A proxy in backoff or being replaced would fail for its own reasons.
const usable = new Set(["new", "healthy", "degraded"]);
const proxies = JSON.parse(readFileSync(listFile, "utf8"))
  .proxies.filter((proxy) => usable.has(proxy.state))
  .sort((a, b) => (a.id < b.id ? -1 : 1));
if (proxies.length < 2) {
  console.error(`the pool has ${proxies.length} usable proxies; the self-test needs two`);
  process.exit(1);
}

const profiles = JSON.parse(readFileSync(configFile, "utf8")).http.exact_profiles;
const newest = (majors) => Math.max(...majors);
const chrome = `chrome_${newest(profiles.chromium)}`;
const firefox = `firefox_${newest(profiles.firefox)}`;

// No proxy twice, also in a pool smaller than the tries.
const DAYS = 3;
const taken = new Set();
for (let back = 0; back < DAYS; back += 1) {
  [chrome, firefox].forEach((profile, at) => {
    const steps = 2 * (day - back) + at;
    const place = ((steps % proxies.length) + proxies.length) % proxies.length;
    if (!taken.has(place)) {
      taken.add(place);
      const { id, observed_country: observed, country } = proxies[place];
      console.log(`${profile} ${id} ${place + 1} of ${proxies.length} (${observed ?? country ?? "country unknown"})`);
    }
  });
}
