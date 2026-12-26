#!/usr/bin/env bash
# try: Kage is killed while a proxy's replacement is unanswered: one request, one unit, one new persona
# limit: 40m
#
# Two worlds on a fake Webshare of this try's own (tests/qa/infra/pool/webshare.mjs cannot
# hold an answer back, and forgets everything when it starts again). The first
# request to replace is never answered; Kage is killed and started again.
#   done  the provider has swapped the address before Kage is killed
#   busy  the provider is still working at the restart, and for 7 minutes in all
#
# Shortened, to bring the request within minutes: replace_after 6h -> 40s, backoff
# 1m..1h -> 2s..1m, cycles 3 -> 2, probe interval 5m -> 20s. How long an unanswered
# request is waited for is no setting. The backoff may not be much shorter: a proxy
# that is due is asked for only while it is in backoff, and the maintenance pass
# that asks runs every 10 s; with the shipped times it is in backoff for long.
set -uo pipefail
source "${QA3}/lib.sh"

DIR='' OLD_ID='' OLD_IP='' OLD_PERSONA=''

# --- helpers ----------------------------------------------------------------

# seen <jq>: of what the fake provider wrote down.
seen() { jq --raw-output "$1" "${DIR}/state.json" 2> /dev/null; }
# within <seconds> <command...>: waits for it, and says nothing: the check after it judges.
within() {
    local end=$((SECONDS + $1))
    shift
    until "$@" > /dev/null 2>&1; do
        if [ "${SECONDS}" -ge "${end}" ]; then return 1; fi
        sleep 1
    done
}
# control <what> <got> <wanted>: the moment the try is after. Without it nothing is judged.
control() {
    if [ "$2" = "$3" ]; then note "control: $1"; else
        not_met "$1 (got '$2', wanted '$3')"
        finish
    fi
}
row() { sql "SELECT state, coalesce(replacement_ticket, ''), replacement_requested_at IS NOT NULL, coalesce(replacement_reason, '') FROM proxies WHERE id = '${OLD_ID}'"; }
state_of_old() { sql "SELECT state FROM proxies WHERE id = '${OLD_ID}'"; }
budget_rows() { sql "SELECT count(*) FROM proxies WHERE replacement_requested_at IS NOT NULL"; }
events() { sql "SELECT count(*) FROM health_events WHERE kind = '$1'"; }
old_retired() { [ "$(state_of_old)" = retired ]; }
persona_retired() { [ "$(sql "SELECT state FROM personas WHERE id = '${OLD_PERSONA}'")" = retired ]; }
three_ready() { [ "$(cli persona list --json | jq '[.personas[] | select(.ready)] | length')" -ge 3 ]; }
lists_at_least() { [ "$(seen .lists)" -ge "$1" ]; }
log_reads_at_least() { [ "$(seen .logReads)" -ge "$1" ]; }
asked_to_replace() { [ "$(seen '.posts | length')" -ge 1 ]; }
provider_done() { [ "$(seen '.replacements[0].done')" = true ]; }
since_request_ms() { echo $(($(date +%s%3N) - $(seen '.posts[0].at_ms'))); }
request_older_than() { [ "$(since_request_ms)" -ge "$1" ]; }

write_fake() {
    cat > "${DIR}/fake.mjs" << 'EOF'
// A fake Webshare API after tests/qa/infra/pool/webshare.mjs, with three differences:
// what it knows is in a file and outlives a restart; a replacement takes
// --work-ms, during which a second one is refused as `active_replacement`
// (spec §7.2); and the first request to replace is never answered.
import dns from 'node:dns';
import fs from 'node:fs';
import http from 'node:http';

const args = process.argv.slice(2);
const workMs = Number(args[args.indexOf('--work-ms') + 1]);
const FILE = '/try/state.json';
const letters = ['a', 'b', 'c', 'd', 'e'];
const describe = (name) => {
  const x = name.slice(-1);
  return { name, id: String(1000 + letters.indexOf(x)), port: 3128, username: `provider-${x}`, password: `e2e-only-${x}` };
};
let state = {
  active: ['proxy-a', 'proxy-b', 'proxy-c'],
  reserve: ['proxy-d', 'proxy-e'],
  known: {},
  posts: [],
  replacements: [],
  replaced: [],
  lists: 0,
  logReads: 0,
};
if (fs.existsSync(FILE)) state = JSON.parse(fs.readFileSync(FILE, 'utf8'));
const save = () => {
  fs.writeFileSync(`${FILE}.new`, JSON.stringify(state));
  fs.renameSync(`${FILE}.new`, FILE);
};
// The first address a name had: a stopped container's name no longer resolves.
const addressOf = async (name) => {
  if (!state.known[name]) {
    try {
      state.known[name] = (await dns.promises.lookup(name, { family: 4 })).address;
    } catch {
      return null;
    }
  }
  return state.known[name];
};
const advance = async () => {
  for (const record of state.replacements) {
    if (record.done || Date.now() < record.due) continue;
    const next = state.reserve.shift();
    state.active.splice(state.active.indexOf(record.name), 1);
    state.active.push(next);
    state.replaced.unshift({
      id: 5000 + state.replaced.length,
      reason: 'proxy_replaced',
      proxy: record.ip,
      proxy_port: 3128,
      proxy_country_code: 'DE',
      replaced_with: await addressOf(next),
      replaced_with_port: 3128,
      replaced_with_country_code: 'DE',
      created_at: new Date(record.due).toISOString(),
    });
    record.done = true;
  }
};
const listed = async (name) => {
  const entry = describe(name);
  return {
    id: entry.id,
    username: entry.username,
    password: entry.password,
    proxy_address: await addressOf(name),
    port: entry.port,
    valid: true,
    last_verification: new Date().toISOString(),
    country_code: 'DE',
    city_name: 'Berlin',
    asn_name: 'QA Net',
    asn_number: 64500,
    high_country_confidence: true,
    created_at: '2026-10-01T00:00:00Z',
  };
};
const json = (res, status, value) => {
  res.writeHead(status, { 'content-type': 'application/json' });
  res.end(JSON.stringify(value));
};
const refuse = (res, code) => json(res, 400, { type: 'validation_error', errors: [{ code, detail: code, attr: null }] });
const page = (results) => ({ count: results.length, next: null, previous: null, results });

const handle = async (req, res, body) => {
  const path = new URL(req.url ?? '/', 'http://fake.invalid').pathname.replace(/^\/api\//, '');
  if (!/^Token \S+$/.test(String(req.headers.authorization ?? ''))) return json(res, 401, { detail: 'Invalid token.' });
  await advance();
  if (path === 'v2/proxy/list/') {
    const results = await Promise.all(state.active.map(listed));
    state.lists += 1;
    return json(res, 200, page(results));
  }
  if (path === 'v2/proxy/list/replaced/') {
    state.logReads += 1;
    return json(res, 200, page(state.replaced));
  }
  if (path === 'v3/proxy/replace/' && req.method === 'POST') {
    const ip = JSON.parse(body || '{}')?.to_replace?.ip_addresses?.[0];
    const first = state.posts.length === 0;
    const name = state.active.find((n) => state.known[n] === ip);
    const busy = state.replacements.some((r) => !r.done);
    const post = { at_ms: Date.now(), ip, answer: busy ? 'active_replacement' : name ? 'accepted' : 'invalid' };
    state.posts.push(post);
    if (busy) return refuse(res, 'active_replacement');
    if (!name) return refuse(res, 'invalid');
    const record = { id: 9000 + state.replacements.length, name, ip, due: Date.now() + workMs, done: false };
    state.replacements.push(record);
    await advance();
    if (first) return undefined; // taken, and never answered
    return json(res, 201, { id: record.id, state: 'validating', dry_run: false, created_at: new Date().toISOString() });
  }
  const status = path.match(/^v3\/proxy\/replace\/(\d+)\/$/);
  if (status) {
    const record = state.replacements.find((r) => String(r.id) === status[1]);
    if (!record) return json(res, 404, { detail: 'Not found.' });
    const n = record.done ? 1 : 0;
    return json(res, 200, { id: record.id, state: record.done ? 'completed' : 'processing', proxies_removed: n, proxies_added: n, error: null, error_code: null });
  }
  const day = 86400000;
  if (path === 'v2/subscription/') {
    return json(res, 200, { id: 1, plan: 77, start_date: new Date(Date.now() - 5 * day).toISOString(), end_date: new Date(Date.now() + 25 * day).toISOString(), renewals_enabled: true, paused: false, throttled: false });
  }
  if (path === 'v2/subscription/plan/77/') {
    const used = state.replacements.length;
    return json(res, 200, { id: 77, status: 'active', proxy_type: 'static', proxy_subtype: 'residential', proxy_count: state.active.length, proxy_countries: { DE: state.active.length }, bandwidth_limit: 250, proxy_replacements_total: 10, proxy_replacements_used: used, proxy_replacements_available: 10 - used });
  }
  if (path === 'v3/proxy/config') {
    return json(res, 200, { auto_replace_invalid_proxies: true, auto_replace_low_country_confidence_proxies: false, auto_replace_out_of_rotation_proxies: false, auto_replace_failed_site_check_proxies: false });
  }
  if (path === 'v3/proxy/list/stats') return json(res, 200, { available_countries: { DE: state.reserve.length } });
  if (path === 'v2/stats/') return json(res, 200, []);
  return json(res, 404, { detail: 'Not found.' });
};

// One request at a time, and what it changed is written before the next.
let queue = Promise.resolve();
http
  .createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      queue = queue
        .then(() => handle(req, res, Buffer.concat(chunks).toString('utf8')))
        .then(save)
        .catch((error) => {
          console.error(String(error));
          res.destroy();
        });
    });
  })
  .listen(9480, '127.0.0.1', () => console.log('listening'));

for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
EOF
}

# interrupted <world> <work-ms>: a new world, proxy-a dies, Kage asks for its
# replacement, is killed before the answer, and is started again.
interrupted() {
    WORLD="$1"
    DIR="${OUT}/fake-$1"
    mkdir -p "${DIR}" && chmod 777 "${DIR}"
    write_fake
    chmod 644 "${DIR}/fake.mjs"
    cat > "${DIR}/overlay.yaml" << EOF
services:
  kage:
    environment:
      KAGE__PROXIES__REPLACE_AFTER: 40s
      KAGE__PROXIES__BACKOFF_BASE: 2s
      KAGE__PROXIES__BACKOFF_CAP: 1m
      KAGE__PROXIES__BACKOFF_CYCLES: "2"
      KAGE__PROXIES__HEALTH__INTERVAL: 20s
  webshare:
    volumes:
      - $(realpath "${DIR}"):/try
    command: [/try/fake.mjs, --work-ms, "$2"]
EOF
    up --overlay=/scripts/qa/infra/pool/five-proxies.yaml --overlay=/scripts/qa/infra/pool/webshare.yaml \
        "--overlay=${DIR}/overlay.yaml" || exit 3

    OLD_IP="$(seen '.known["proxy-a"] // empty')"
    OLD_ID="$(sql "SELECT id FROM proxies WHERE host = '${OLD_IP}' AND state <> 'retired'")"
    OLD_PERSONA="$(sql "SELECT id FROM personas WHERE proxy_id = '${OLD_ID}' AND retired_at IS NULL")"
    control "proxy-a is in the pool" "$([ -n "${OLD_ID}" ] && echo yes)" yes
    control "and carries a persona" "$([ -n "${OLD_PERSONA}" ] && echo yes)" yes
    control "nothing was asked of the provider yet" "$(seen '.posts | length')" 0

    svc kill proxy-a > /dev/null 2>&1
    within 300 asked_to_replace
    control "Kage asked the provider to replace it" "$(seen '.posts[0].ip')" "${OLD_IP}"
    control "it is on record, and no ticket has come" "$(row)" 'replacing||t|unreachable'
    local kage
    kage="$(_container kage)"
    svc kill kage > /dev/null 2>&1
    control "Kage is dead" "$(docker inspect --format '{{.State.Running}}' "${kage}")" false
    control "it had not stopped waiting for the answer by itself" \
        "$(grep --count 'the outcome of the replacement request is unknown' <<< "$(klog kage)")" 0
    control "the database still has no ticket" "$(row)" 'replacing||t|unreachable'
    note "$(since_request_ms) ms after the request"

    local lists
    lists="$(seen .lists)"
    docker start "${kage}" > /dev/null
    within 240 curl --silent --fail --max-time 3 "$(base)/readyz"
    control "Kage answers again" "$(curl --silent --output /dev/null --write-out '%{http_code}' --max-time 5 "$(base)/readyz")" 200
    # The fake lives in kage's network, which is a new one now.
    docker restart "$(dc ps --all --quiet webshare)" > /dev/null
    within 120 lists_at_least $((lists + 1))
    control "the restarted Kage reads the provider's list" "$(lists_at_least $((lists + 1)) && echo yes)" yes
}

# judge <run>: what must be true once the provider is done.
judge() {
    local run="$1" new_ip new_id lists
    within 150 old_retired
    within 150 persona_retired
    within 240 three_ready
    # Two more syncs, so that a late second request or alert would be there.
    lists="$(seen .lists)"
    within 90 lists_at_least $((lists + 2))

    control "${run}: the provider swapped the address, once" "$(seen '.replaced | length')" 1
    note "requests at the provider: $(seen '[.posts[].answer] | group_by(.) | map("\(.[0]) x\(length)") | join(", ")')"
    new_ip="$(seen '.known["proxy-d"] // empty')"
    new_id="$(sql "SELECT id FROM proxies WHERE host = '${new_ip}' AND state <> 'retired'")"

    equal "${run}: one request to replace at the provider" "$(seen '.posts | length')" 1
    equal "${run}: one request on Kage's record" "$(events proxy_replacement_requested)" 1
    equal "${run}: one unit of the budget, in the database" "$(budget_rows)" 1
    call GET /v1/admin/pool '' "$(admin)"
    equal "${run}: one unit of the budget, as the pool reports it" "$(value .proxies.replacements_this_month)" 1
    equal "${run}: the old proxy is retired, as the one Kage replaced" "$(row)" 'retired||t|unreachable'
    equal "${run}: the old persona ended with it" \
        "$(sql "SELECT state, retire_reason FROM personas WHERE id = '${OLD_PERSONA}'")" 'retired|proxy_retired'
    equal "${run}: one new proxy, four rows in all" \
        "$([ -n "${new_id}" ] && echo yes) $(sql 'SELECT count(*) FROM proxies')" 'yes 4'
    equal "${run}: one new persona on it" \
        "$(sql "SELECT count(*) FROM personas WHERE proxy_id = '${new_id:-00000000-0000-0000-0000-000000000000}' AND retired_at IS NULL")" 1
    equal "${run}: four personas in all, none more" "$(sql 'SELECT count(*) FROM personas')" 4
    equal "${run}: three personas are ready again" "$(three_ready && echo yes)" yes
    equal "${run}: no replacement_failed for a replacement that was carried out" "$(events replacement_failed)" 0
    equal "${run}: nobody is told the provider replaced it by itself" "$(events provider_replaced_proxy)" 0
    note "events: $(sql "SELECT kind, count(*) FROM health_events WHERE subject_id = '${OLD_ID}' GROUP BY kind ORDER BY kind" | tr '\n' ' ')"
}

# --- done: the provider has done it, Kage never heard -------------------------

echo "==> done: the address was swapped before Kage was killed"
interrupted done1 0
judge done
keep_logs
stack down "${WORLD}" > /dev/null 2>&1

# --- busy: the provider is still at work ----------------------------------------

echo "==> busy: the provider is still working when Kage is back, 7 minutes in all"
interrupted busy1 420000
control "the provider is still working" "$(seen '.replacements[0].done')" false

# Kage must have asked what became of it, twice, before anything is judged.
reads="$(seen .logReads)"
within 90 log_reads_at_least $((reads + 2))
control "the restarted Kage looks for it in the provider's log" "$(log_reads_at_least $((reads + 2)) && echo yes)" yes
control "still within 5 minutes of the request" "$(request_older_than 290000 || echo yes)" yes
equal "busy, early: the proxy is waited for" "$(state_of_old)" replacing
equal "busy, early: one request at the provider" "$(seen '.posts | length')" 1
equal "busy, early: one unit of the budget" "$(budget_rows)" 1

within 400 request_older_than 350000
control "the request is over 5 minutes old" "$(request_older_than 350000 && echo yes)" yes
control "and the provider is still working on it" "$(seen '.replacements[0].done')" false
equal "busy, after 5 minutes: the proxy is still waited for" "$(state_of_old)" replacing
equal "busy, after 5 minutes: one request at the provider" "$(seen '.posts | length')" 1
equal "busy, after 5 minutes: the unit of the budget is still taken" "$(budget_rows)" 1
equal "busy, after 5 minutes: nothing says it failed" "$(events replacement_failed)" 0

within 200 provider_done
control "the provider is done" "$(seen '.replacements[0].done')" true
judge busy
finish
