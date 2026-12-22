// Runs the two http self-tests of one live run, each through the first of
// its proxies that reaches the echo (F152).
//
//   node run-http-selftests.mjs <pick-selftest-pair output> <directory> <kage command...>
//
// Writes `<directory>/<profile>.json`, the report of each profile. Only a
// proxy through which no connection came about is passed over for the next
// one: it did not open its tunnel, or the time ran out while the tunnel or
// the TLS handshake through it was being made (F284). The echo answered
// nothing then, so nothing was judged. Whatever else goes wrong, a
// fingerprint that differs first of all, is the result, and so is a time that
// ran out once the connection was there. Says which proxies were passed over,
// by their place in the provider's list and their country, never by address. Exits 1 when a
// profile has no passing self-test.
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

/**
 * What `kage` says when no connection came about (kage-http's
 * `HttpError::Connect` and `HttpError::Timeout` at `Stage::Connecting`),
 * and how the output of this script calls it.
 */
const NO_CONNECTION = [
  [/the proxy did not open the tunnel/, "did not open the tunnel"],
  [/timed out after \S+ while connecting/, "ran out of time before the connection was there"],
];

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
  let connected = false;
  for (const { id, name } of proxies) {
    console.log(`    ${profile} through proxy ${name}`);
    const run = spawnSync(
      command,
      [...args, "selftest", "http", "--proxy", id, "--profile", profile, "--json"],
      { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 64 * 1024 * 1024 },
    );
    process.stderr.write(run.stderr ?? "");
    const why = NO_CONNECTION.find(([said]) => said.test(run.stderr ?? ""))?.[1];
    if (run.status !== 0 && why !== undefined) {
      console.log(`    proxy ${name} ${why}`);
      continue;
    }
    // A failing self-test still prints its report; the judge reads it.
    writeFileSync(join(directory, `${profile}.json`), run.stdout ?? "");
    connected = true;
    failed ||= run.status !== 0;
    break;
  }
  if (!connected) {
    console.error(`error: none of ${proxies.length} proxies got a connection to the echo for ${profile}`);
    failed = true;
  }
}
process.exit(failed ? 1 : 0);
