// Runs the two http self-tests of one live run, each through the first of
// its proxies that opens a tunnel (F152).
//
//   node run-http-selftests.mjs <pick-selftest-pair output> <directory> <kage command...>
//
// Writes `<directory>/<profile>.json`, the report of each profile. Only a
// proxy that did not open its tunnel is passed over for the next one: the
// echo never heard of that try, so it saw no address and judged nothing.
// Whatever else goes wrong, a fingerprint that differs first of all, is the
// result. Says which proxies were passed over, by their place in the
// provider's list and their country, never by address. Exits 1 when a
// profile has no passing self-test.
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/** What `kage` says when the proxy is the one that failed (kage-http's `HttpError::Connect`). */
const NO_TUNNEL = "the proxy did not open the tunnel";

const [picksFile, directory, command, ...args] = process.argv.slice(2);
if (!picksFile || !directory || !command) {
  console.error("usage: run-http-selftests.mjs <picks> <directory> <kage command...>");
  process.exit(2);
}

/** The proxies of each profile, in the order they are tried. */
const tries = new Map();
for (const line of readFileSync(picksFile, "utf8").split("\n").filter(Boolean)) {
  const [profile, id, ...name] = line.split(" ");
  tries.set(profile, [...(tries.get(profile) ?? []), { id, name: name.join(" ") }]);
}

let failed = tries.size === 0;
for (const [profile, proxies] of tries) {
  let opened = false;
  for (const { id, name } of proxies) {
    console.log(`    ${profile} through proxy ${name}`);
    const run = spawnSync(
      command,
      [...args, "selftest", "http", "--proxy", id, "--profile", profile, "--json"],
      { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 64 * 1024 * 1024 },
    );
    process.stderr.write(run.stderr ?? "");
    if (run.status !== 0 && (run.stderr ?? "").includes(NO_TUNNEL)) {
      console.log(`    proxy ${name} did not open the tunnel`);
      continue;
    }
    // A failing self-test still prints its report; the judge reads it.
    writeFileSync(join(directory, `${profile}.json`), run.stdout ?? "");
    opened = true;
    failed ||= run.status !== 0;
    break;
  }
  if (!opened) {
    console.error(`error: none of ${proxies.length} proxies opened a tunnel for ${profile}`);
    failed = true;
  }
}
process.exit(failed ? 1 : 0);
