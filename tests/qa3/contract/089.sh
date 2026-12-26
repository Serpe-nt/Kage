#!/usr/bin/env bash
# try: how long an imported or handed-over cookie may live: each sidecar alone, then level 1 to a Firefox page
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

# Part A: no Kage and no world. The sidecar as compose sets it up, on a network
# with no way out, and a client inside its container that is the persona's proxy
# and the site. One import per lifetime; after each an export and a page.
cat > "${OUT}/client.mjs" << 'JS'
import http from 'node:http';
import { randomBytes, randomUUID } from 'node:crypto';

const ENGINE = process.env.ENGINE;
const TOKEN = process.env.SIDECAR_TOKEN;
const PORT = Number(process.env.SIDECAR_PORT || 8090);
const HOST = 'site.test:8080';
const SITE = `http://${HOST}`;
const DAY = 86_400_000;

const say = (line) => process.stdout.write(`${line}\n`);
const note = (text) => say(`     ${ENGINE}: ${text}`);
const brief = (value) => String(JSON.stringify(value) ?? 'nothing').slice(0, 900);
function check(ok, what, expected, came) {
  say(ok ? `PASS ${ENGINE}: ${what}` : `FAIL ${ENGINE}: ${what} :: expected: ${expected}; came: ${brief(came)}`);
  return Boolean(ok);
}
const notMet = (what) => say(`NOTMET ${ENGINE}: ${what}`);

// The site, which is the persona's proxy too: what each page was sent.
const seen = new Map();
const site = http.createServer((req, res) => {
  let url;
  try {
    url = new URL(req.url);
  } catch {
    res.writeHead(400).end();
    return;
  }
  if (url.host !== HOST) {
    res.writeHead(502, { connection: 'close' }).end();
    return;
  }
  req.resume();
  if (url.pathname !== '/page') {
    res.writeHead(404).end();
    return;
  }
  seen.set(url.search, req.headers.cookie ?? '');
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end('<!doctype html><html><head><meta charset="utf-8"><title>words</title></head><body><h1>words</h1><p>Some quiet words.</p></body></html>');
});
site.on('connect', (_req, socket) => {
  socket.on('error', () => {});
  socket.end('HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n');
});
site.on('clientError', (_error, socket) => socket.destroy());

function call(method, route, body) {
  return new Promise((resolve) => {
    const data = body === undefined ? undefined : JSON.stringify(body);
    const headers = { 'x-kage-sidecar-token': TOKEN };
    if (data !== undefined) {
      headers['content-type'] = 'application/json';
      headers['content-length'] = Buffer.byteLength(data);
    }
    const request = http.request({ host: '127.0.0.1', port: PORT, method, path: route, headers, agent: false }, (res) => {
      let text = '';
      res.setEncoding('utf8');
      res.on('data', (chunk) => (text += chunk));
      res.on('end', () => {
        let parsed = text;
        try {
          parsed = JSON.parse(text);
        } catch {}
        resolve({ status: res.statusCode, body: parsed });
      });
      res.on('error', (error) => resolve({ status: 0, body: error.message }));
    });
    request.on('error', (error) => resolve({ status: 0, body: error.message }));
    request.setTimeout(100_000, () => request.destroy(new Error('no answer within 100 s')));
    request.end(data);
  });
}

let context = null;
const navigate = (tag) =>
  call('POST', `/v1/contexts/${context}/navigate`, {
    url: `${SITE}/page?${tag}`,
    wait: { until: 'load' },
    capture: { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
    timeout_ms: 60_000,
  });
const arrived = (tag, a) => a.status === 200 && a.body.error === null && a.body.status === 200 && seen.has(`?${tag}`);
const exported = () => call('POST', `/v1/contexts/${context}/state/export`, { origin: SITE });
const sentNames = (tag) => (seen.get(`?${tag}`) ?? '').split(/;\s*/).filter(Boolean).map((c) => c.split('=')[0]);
const days = (at) => (at === null ? 'session' : `${((Date.parse(at) - Date.now()) / DAY).toFixed(4)} d`);

const LIFETIMES = [
  ['d30', '30 days', () => 30 * DAY],
  ['d399', '399 days', () => 399 * DAY],
  ['d400less60', '400 days less 60 s', () => 400 * DAY - 60_000],
  ['d400less2', '400 days less 2 s', () => 400 * DAY - 2_000],
  ['d400', '400 days exactly', () => 400 * DAY],
  ['d400plus60', '400 days plus 60 s', () => 400 * DAY + 60_000],
  ['d401', '401 days', () => 401 * DAY],
  ['y2', '2 years', () => 730 * DAY],
  ['y2030', '2030-01-01', () => Date.parse('2030-01-01T00:00:00Z') - Date.now()],
  ['session', 'expires_at null', null],
];

async function main() {
  await new Promise((resolve) => site.listen(3128, '127.0.0.1', resolve));
  const generated = await call('POST', '/v1/personas/generate', {
    seed: randomBytes(32).toString('hex'),
    claimed_os: ENGINE === 'chromium' ? 'linux' : 'windows',
    languages: ['en-GB', 'en'],
    generator: ENGINE === 'chromium' ? null : 'camoufox-js',
  });
  if (!check(generated.status === 200, 'ordinary: a persona is generated', '200', generated)) return;
  const id = randomUUID();
  const opened = await call('POST', '/v1/contexts', {
    persona_id: id,
    fingerprint: generated.body.fingerprint,
    proxy: { server: 'http://127.0.0.1:3128', username: 'try', password: randomUUID() },
    locale: 'en-GB',
    languages: ['en-GB', 'en'],
    timezone: 'Europe/London',
    geolocation: null,
    screen: generated.body.summary.screen,
    profile_dir: `personas/${id}`,
  });
  if (!check(opened.status === 201, 'ordinary: a context opens', '201', opened)) return;
  context = opened.body.context_id;
  note(`browser major ${generated.body.summary.browser_major}`);
  const first = await navigate('first');
  if (!check(arrived('first', first), 'ordinary: a page is loaded', '200, error null, the site asked', first)) return;

  const rows = [];
  const kept = [];
  for (const [name, label, length] of LIFETIMES) {
    const at = Date.now();
    const wanted = length === null ? null : new Date(at + length()).toISOString();
    const long = length !== null && length() > 400 * DAY;
    const cookie = { domain: 'site.test', host_only: true, path: '/', name, value: 'v', secure: false, http_only: false, same_site: 'lax', expires_at: wanted };
    const answer = await call('POST', `/v1/contexts/${context}/state/import`, { origin: SITE, cookies: [cookie] });
    const state = await exported();
    const page = await navigate(name);
    if (answer.status !== 200 || state.status !== 200 || !arrived(name, page)) {
      check(false, `${label}: the import, the export and the next page are answered`, '200 each, and the page asked for', { answer, state: state.status, page: page.status, error: page.body?.error });
      continue;
    }
    const { imported, rejected } = answer.body;
    const got = state.body.cookies.find((c) => c.name === name);
    const sent = sentNames(name).includes(name);
    const why = rejected.map((r) => r.reason).join(',');
    rows.push(`${label.padEnd(20)} | imported ${imported} | rejected ${why || '-'} | export ${got ? days(got.expires_at) : 'ABSENT'} | site ${sent ? 'sent' : 'NOT SENT'}`);
    check(imported + rejected.length === 1, `${label}: the answer counts the cookie once`, 'imported + rejected = 1', answer.body);
    if (imported === 1) {
      const there = check(got !== undefined, `${label}: counted imported, so the export has it`, 'the cookie in the export', { answer: answer.body, export: state.body.cookies.map((c) => c.name) });
      check(sent, `${label}: counted imported, so the next page is sent it`, `${name}=v in the Cookie header`, seen.get(`?${name}`));
      if (there) {
        kept.push(name);
        if (wanted === null) check(got.expires_at === null, `${label}: the export says it is a session cookie`, 'null', got.expires_at);
        else {
          const asSent = got.expires_at !== null && Math.abs(Date.parse(got.expires_at) - Date.parse(wanted)) <= 2000;
          const cut = got.expires_at !== null && Math.abs(Date.parse(got.expires_at) - (at + 400 * DAY)) <= 120_000;
          check(asSent || (long && cut), `${label}: the export's expires_at`, long ? `${wanted}, or cut to 400 days` : wanted, got.expires_at);
        }
      }
    } else {
      check(long, `${label}: a lifetime of 400 days or less is imported`, 'imported 1', answer.body);
      check(got === undefined && !sent, `${label}: refused, so neither exported nor sent`, 'absent', { export: got ?? null, sent });
    }
  }

  const last = await exported();
  const page = await navigate('last');
  if (last.status === 200 && arrived('last', page)) {
    const names = last.body.cookies.map((c) => c.name);
    const lost = kept.filter((n) => !names.includes(n));
    const unsent = kept.filter((n) => !sentNames('last').includes(n));
    check(lost.length === 0 && unsent.length === 0, 'after all imports every cookie that was there is still exported and sent', 'none lost', { lost, unsent });
  } else check(false, 'the last export and page are answered', '200', { export: last.status, page: page.status });
  note('the table (lifetime | answer | export, days from now | site):');
  for (const row of rows) note(`  ${row}`);
  await call('DELETE', `/v1/contexts/${context}`);
}

try {
  await main();
} catch (error) {
  say(`FAIL ${ENGINE}: the client itself failed :: ${String(error?.stack ?? error).slice(0, 900).replace(/\n/g, ' ')}`);
}
say('END');
site.closeAllConnections();
site.close();
JS
chmod a+r "${OUT}/client.mjs"

SIDECAR_TOKEN="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
export SIDECAR_TOKEN

cleanup() {
    docker rm --force --volumes qa3-089-chromium qa3-089-firefox > /dev/null 2>&1
    docker network rm qa3-089 > /dev/null 2>&1
}
trap cleanup EXIT
scrubbed_log() { docker logs "$1" 2>&1 | sed "s/${SIDECAR_TOKEN}/<token>/g"; }

docker network create --internal qa3-089 > /dev/null || { _bench "no network"; exit 3; }

sidecar_up() { docker exec "qa3-089-$1" node dist/healthcheck.js; }

one_engine() {
    local engine="$1" name="qa3-089-$1" own=(--pids-limit 1024) line rest ended=0 failed_before="${_failed}"
    if [ "${engine}" = chromium ]; then own=(--pids-limit 4096 --security-opt "seccomp=${QA_REPO}/deploy/seccomp/chromium.json"); fi
    echo "==> part A, ${engine}"
    docker run --detach --label qa3 --name "${name}" --network qa3-089 \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true "${own[@]}" \
        --init --shm-size 1g --tmpfs /tmp --memory 4g --cpus 2 \
        --volume /var/lib/kage/personas --volume /var/lib/kage/artifacts/sidecar \
        --volume "$(realpath "${OUT}/client.mjs"):/try/client.mjs:ro" \
        --env SIDECAR_TOKEN --env SIDECAR_MAX_CONTEXTS=1 --env SIDECAR_CONTEXT_IDLE_MS=900000 --env SIDECAR_AUDIO=pulse \
        "kage-browser-${engine}:dev" > /dev/null || { _bench "the ${engine} sidecar did not start"; exit 3; }
    until_true 90 "the ${engine} sidecar answers its health check" sidecar_up "${engine}"
    if [ "${HELD}" != true ]; then
        scrubbed_log "${name}" | tail -n 30 | cut -c 1-400
        docker rm --force --volumes "${name}" > /dev/null
        return
    fi
    while IFS= read -r line; do
        case "${line}" in
        "PASS "*) pass "${line#PASS }" ;;
        "FAIL "*)
            rest="${line#FAIL }"
            fail "${rest%% :: *}" "${rest#* :: }"
            ;;
        "NOTMET "*) not_met "${line#NOTMET }" ;;
        END) ended=1 ;;
        *) echo "${line}" ;;
        esac
    done < <(timeout 600 docker exec --env "ENGINE=${engine}" "${name}" node /try/client.mjs 2>&1)
    equal "part A, ${engine}: the client ran to its end" "${ended}" 1
    if [ "${_failed}" -gt "${failed_before}" ]; then
        note "${engine}: the sidecar's last warnings and lines about cookies:"
        scrubbed_log "${name}" | grep -iE '"level":("WARN"|"ERROR"|"warn"|"error"|[45]0)|cookie' | tail -n 30 | cut -c 1-500 | sed 's/^/     | /'
    fi
    scrubbed_log "${name}" > "${OUT}/sidecar-${engine}.log"
    docker rm --force --volumes "${name}" > /dev/null
}

one_engine chromium
one_engine firefox

# Part B: the stack. A site sets long-lived cookies to a Firefox persona's http
# client (level 1), and the same persona's browser (level 3) asks next. Level 1
# is for Firefox personas only and level 0 has no persona and no jar, so there
# is no such handoff to Chromium.
echo "==> part B"
up || { [ "${_failed}" -gt 0 ] && finish; exit 3; }

HOST=page-a.test
SITE_B="http://${HOST}:8091"
NAMES=(month days400 years2 y2030)
page "$(jq --null-input --compact-output --arg host "${HOST}" '{host: $host, path: "/set",
    headers: {"content-type": "text/html; charset=utf-8", "cache-control": "no-store", "set-cookie": [
        "month=v; Path=/; Max-Age=2592000",
        "days400=v; Path=/; Max-Age=34560000",
        "years2=v; Path=/; Max-Age=63072000",
        "y2030=v; Path=/; Expires=Tue, 01 Jan 2030 00:00:00 GMT"]},
    body: "<!doctype html><title>Set</title><h1>Set</h1><p>A page that sets cookies.</p>"}')" || exit 3
page "$(jq --null-input --compact-output --arg host "${HOST}" '{host: $host, path: "/look",
    headers: {"content-type": "text/html; charset=utf-8", "cache-control": "no-store"},
    body: "<!doctype html><title>Look</title><h1>Look</h1><p>A page with some words on it.</p>"}')" || exit 3

call POST /v1/sessions '{"id":"c089","persona":{"engines":["firefox"]},"domain":"page-a.test"}'
must expect 201 "a session with a Firefox persona"

# visit <path> <level> <what>
visit() {
    fetch "${SITE_B}$1" "$2" '"session_id":"c089"'
    check "$3: a page at level $2 by the Firefox persona" \
        ".outcome == \"ok\" and .level == $2 and .persona.engine == \"firefox\""
}
# The names of the cookies the site was sent with a request, one per line.
sent_with() { jq --raw-output --arg url "$1" --arg host "${HOST}" '[.[] | select(.url == $url and .host == $host)] | last | (.headers.cookie // "") | split("; ") | .[] | split("=")[0]' <<< "$(pages_seen)"; }
asked_at() { jq --raw-output --arg url "$1" '[.[] | select(.url == $url)] | last | .at // empty' <<< "$(pages_seen)"; }
# all_sent <path> <what>: every one of the four, and the site asked once.
all_sent() {
    local name got
    equal "$2: the site was asked for it once" "$(asked "$1")" 1
    got="$(sent_with "$1")"
    for name in "${NAMES[@]}"; do
        if grep --quiet --line-regexp "${name}" <<< "${got}"; then
            pass "$2: the site was sent ${name}"
        else
            fail "$2: the site was sent ${name}" "expected: ${name} in the Cookie header"$'\n'"got: ${got:-no cookie}"$'\n'"answer: ${BODY:0:1500}"
        fi
    done
}
jar() { cli cookies list --domain "${HOST}" --json 2> /dev/null; }
# jar_has <what>: each of the four in the jar, none longer than 400 days.
jar_has() {
    local name at left list
    list="$(jar)"
    for name in "${NAMES[@]}"; do
        at="$(jq --raw-output --arg name "${name}" '[.cookies[] | select(.name == $name)] | first | .expires_at // empty' <<< "${list}")"
        if [ -z "${at}" ]; then
            fail "$1: the jar has ${name}" "${list}"
            continue
        fi
        left=$(($(date --date "${at}" +%s) - $(date +%s)))
        note "$1: ${name} in the jar until ${at}, ${left} s from now (400 days are 34560000 s)"
        equal "$1: the jar has ${name}, for no longer than 400 days" "$([ "${left}" -le 34560000 ] && echo yes)" yes
    done
}

visit "/look?at=before" 3 "before (the browser is open)"
must equal "before: the site was sent none of the four" "$(sent_with '/look?at=before' | grep --count --line-regexp --extended-regexp 'month|days400|years2|y2030')" 0

visit "/set?at=http" 1 "the cookies are set"
must equal "the site was asked to set the cookies once" "$(asked '/set?at=http')" 1
jar_has "after level 1"

visit "/look?at=now" 3 "at once"
all_sent "/look?at=now" "the browser at once"
set_at="$(asked_at '/set?at=http')"
now_at="$(asked_at '/look?at=now')"
if [ -n "${set_at}" ] && [ -n "${now_at}" ]; then
    note "the browser asked $(($(date --date "${now_at}" +%s) - $(date --date "${set_at}" +%s))) s after the cookies were set"
fi

sleep 5
visit "/look?at=later" 3 "5 s later"
all_sent "/look?at=later" "the browser 5 s later"
# An export replaces what the jar holds (spec 6.4): what the browser dropped is gone here too.
jar_has "after the browser"
visit "/look?at=back" 1 "back at level 1"
all_sent "/look?at=back" "level 1 afterwards"

if [ "${_failed}" -gt 0 ]; then
    note "Kage and the Firefox sidecar, the last lines about cookies and warnings:"
    for service in kage browser-firefox; do
        klog "${service}" | grep -iE 'cookie|"level":("WARN"|"ERROR"|"warn"|"error"|[45]0)' | tail -n 20 | cut -c 1-500 | sed "s/^/     | ${service}: /"
    done
fi
finish
