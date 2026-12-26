#!/usr/bin/env bash
# try: every operation of the OpenAPI document, its documented statuses, every answer held against its schema
# limit: 40m
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

# Every request is kept (head, body, what was wanted) outside OUT, since some
# answers hold tokens; a validator of the try's own, run by the node of the
# browser image, reads them all against the committed document. Numbers in the
# lines below are those of "Expected" in agents/058.md.

X="$(mktemp --directory)"
N=0
MINE="00000000-0000-7000-8000-000000000058"   # the request id the client claims (6)
NOID="0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e"   # well formed, nobody's
: > "$X/index.jsonl"
cp "${QA_REPO}/crates/kage-api/openapi.json" "$X/openapi.json"

redact() { sed -E 's/kage_[0-9a-f]{32}_[A-Za-z0-9_-]+/kage_<redacted>/g'; }

cat > "$X/validate.mjs" <<'JS'
import fs from 'node:fs';
const dir = process.argv[2];
const from = Number(process.argv[3] ?? '0');
const doc = JSON.parse(fs.readFileSync(`${dir}/openapi.json`, 'utf8'));
const lines = fs.readFileSync(`${dir}/index.jsonl`, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l));
const at = (ref) => ref.slice(2).split('/').reduce((o, k) => o[k.replace(/~1/g, '/').replace(/~0/g, '~')], doc);
const deref = (o) => (o && o.$ref ? deref(at(o.$ref)) : o);
const kind = (v) => (v === null ? 'null' : Array.isArray(v) ? 'array' : typeof v);
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const DATE = /^\d{4}-\d\d-\d\d[Tt]\d\d:\d\d:\d\d(\.\d+)?([Zz]|[+-]\d\d:\d\d)$/;

// What a schema says of a value: what is wrong, which members it names, and
// whether the document declares the object open.
function look(schema, v, path) {
  const out = { errs: [], names: new Set(), open: false };
  const bad = (m) => out.errs.push(`${path || '$'}: ${m}`);
  const join = (o) => {
    out.errs.push(...o.errs);
    o.names.forEach((n) => out.names.add(n));
    out.open ||= o.open;
  };
  if (schema === true || schema === undefined) { out.open = true; return out; }
  if (schema.$ref) join(look(at(schema.$ref), v, path));
  for (const part of schema.allOf ?? []) join(look(part, v, path));
  for (const key of ['oneOf', 'anyOf']) {
    if (!schema[key]) continue;
    const tries = schema[key].map((s) => {
      const r = look(s, v, path);
      r.all = [...r.errs, ...unknown(r, v, path)];
      r.isNull = s.type === 'null';
      return r;
    });
    const fit = tries.filter((t) => !t.all.length);
    if (!fit.length) {
      const best = tries.filter((t) => !t.isNull).sort((a, b) => a.all.length - b.all.length)[0] ?? tries[0];
      bad(`fits no branch of ${key}: ${best.all.slice(0, 3).join(' & ')}`);
    } else for (const t of fit) { t.names.forEach((n) => out.names.add(n)); out.open ||= t.open; }
  }
  const types = schema.type === undefined ? null : [schema.type].flat();
  if (types && !types.some((t) => t === kind(v) || (t === 'integer' && Number.isInteger(v)))) {
    bad(`is ${kind(v)}, the schema says ${types.join('|')}`);
    return out;
  }
  if ('const' in schema && schema.const !== v) bad(`is ${JSON.stringify(v)}, not the const ${JSON.stringify(schema.const)}`);
  if (schema.enum && !schema.enum.includes(v)) bad(`${JSON.stringify(v)} is not in the enum`);
  if (typeof v === 'string') {
    if (schema.format === 'uuid' && !UUID.test(v)) bad('is no uuid');
    if (schema.format === 'date-time' && !DATE.test(v)) bad(`is no date-time: ${v}`);
    if (schema.pattern && !new RegExp(schema.pattern, 'u').test(v)) bad('does not match the pattern');
    if (schema.maxLength !== undefined && [...v].length > schema.maxLength) bad('longer than maxLength');
    if (schema.minLength !== undefined && [...v].length < schema.minLength) bad('shorter than minLength');
  }
  if (typeof v === 'number') {
    if (schema.minimum !== undefined && v < schema.minimum) bad(`${v} is below the minimum`);
    if (schema.maximum !== undefined && v > schema.maximum) bad(`${v} is above the maximum`);
    if (schema.format === 'int32' && (v > 2147483647 || v < -2147483648)) bad(`${v} is no int32`);
  }
  if (Array.isArray(v)) {
    if (schema.maxItems !== undefined && v.length > schema.maxItems) bad('more than maxItems');
    if (schema.minItems !== undefined && v.length < schema.minItems) bad('fewer than minItems');
    if (schema.items !== undefined) v.forEach((e, i) => out.errs.push(...full(schema.items, e, `${path}[${i}]`)));
  }
  const bare = !schema.$ref && !schema.allOf && !schema.oneOf && !schema.anyOf && !types && !schema.properties && !schema.enum;
  if (bare) out.open = true;
  if (schema.additionalProperties === true) out.open = true;
  if (kind(v) === 'object') {
    const props = schema.properties ?? {};
    for (const need of schema.required ?? []) if (!(need in v)) bad(`required member \`${need}\` is not there`);
    for (const [k, s] of Object.entries(props)) {
      out.names.add(k);
      if (k in v) out.errs.push(...full(s, v[k], `${path}.${k}`));
    }
    const more = schema.additionalProperties;
    if (more && typeof more === 'object') {
      for (const k of Object.keys(v)) if (!(k in props)) { out.names.add(k); out.errs.push(...full(more, v[k], `${path}.*`)); }
    }
    if (types && types.includes('object') && !schema.properties && more === undefined && !schema.allOf && !schema.oneOf && !schema.$ref) out.open = true;
  }
  return out;
}
function unknown(r, v, path) {
  if (kind(v) !== 'object' || r.open || r.names.size === 0) return [];
  return Object.keys(v).filter((k) => !r.names.has(k)).map((k) => `${path}.${k}: a member the schema does not name`);
}
function full(schema, v, path) {
  const r = look(schema, v, path);
  return [...r.errs, ...unknown(r, v, path)];
}

const MEMBERS = new Set(['type', 'title', 'status', 'detail', 'code', 'request_id', 'field', 'header', 'retry_after_s',
  'constraint', 'item', 'step', 'in', 'scope', 'limit', 'minimum_ms', 'maximum_s', 'level_one_engines', 'open_jobs',
  'max_open_jobs', 'queued_items', 'max_queued_items', 'open_carried', 'max_open_carried', 'open_sessions',
  'max_open_sessions', 'job_id']);

const faults = new Map();
const seen = new Map();
let held = 0;
function read(name) { try { return fs.readFileSync(`${dir}/${name}`); } catch { return Buffer.alloc(0); } }
function headOf(n) {
  const blocks = read(`${n}.head`).toString('latin1').replace(/\r/g, '').split('\n\n').filter((b) => b.startsWith('HTTP/'));
  const rows = (blocks.at(-1) ?? '').split('\n');
  const headers = {};
  for (const row of rows.slice(1)) {
    const i = row.indexOf(':');
    if (i > 0) headers[row.slice(0, i).toLowerCase()] = row.slice(i + 1).trim();
  }
  return { first: rows[0] ?? '', headers };
}
const clean = (s) => s.replace(/kage_[0-9a-f]{32}_[A-Za-z0-9_-]+/g, 'kage_<redacted>').replace(/[\t\r\n]+/g, ' ');

for (const line of lines) {
  const report = line.n > from;
  const fault = (exp, message) => {
    if (!report) return;
    const where = line.op === '-' ? `${line.method} ${line.path.slice(0, 60)}` : line.op;
    const key = `${exp}\t${where} ${line.status}: ${message.replace(/\[\d+\]/g, '[]').slice(0, 400)}`;
    const known = faults.get(key);
    if (known) known.count += 1;
    else faults.set(key, { count: 1, label: line.label, excerpt: clean(`${headOf(line.n).first} ${read(`${line.n}.body`).toString('utf8').slice(0, 700)}`) });
  };
  const body = read(`${line.n}.body`);
  const json = () => { try { return JSON.parse(body.toString('utf8')); } catch { return undefined; } };
  if (line.kind === 'schema') {
    const value = json();
    for (const e of full({ $ref: `#/components/schemas/${line.schema}` }, value, '$')) fault(3, e);
    if (report) held += 1;
    continue;
  }
  const { headers } = headOf(line.n);
  const ct = (headers['content-type'] ?? '').split(';')[0].trim().toLowerCase();
  if (line.status === 0) { fault(2, 'no answer at all'); continue; }
  if (report) held += 1;

  // The request id (6). `bare` is the HTTP layer's own empty refusal.
  const rid = headers['x-request-id'];
  if (!line.bare) {
    if (!rid) fault(6, 'no X-Request-Id');
    else if (!UUID.test(rid) || rid[14] !== '7') fault(6, 'X-Request-Id is no UUIDv7');
    else if (rid === line.mine) fault(6, 'the client\'s X-Request-Id was taken over');
  }
  // What the try wanted (17 and the number of the case).
  if (line.want) {
    const [status, code] = line.want.split(' ');
    const got = json()?.code;
    if (Number(status) !== line.status || (code && got !== code)) fault(/^(\d+):/.exec(line.label)?.[1] ?? 17, `wanted ${line.want} (${line.label}), got ${line.status} ${got ?? ''}`);
  }
  let response = null;
  if (line.op !== '-') {
    const [method, path] = line.op.split(' ');
    const operation = doc.paths[path][method.toLowerCase()];
    const key = `${line.op}\t${line.status}`;
    seen.set(key, (seen.get(key) ?? 0) + 1);
    response = deref(operation.responses[String(line.status)]);
    if (!response) fault(2, 'the document does not list this status');
  }
  if (line.bare) { if (body.length) fault(4, 'the HTTP layer\'s refusal has a body'); continue; }
  if (line.method === 'HEAD') continue;

  if (response) {
    const content = response.content ?? {};
    const media = Object.keys(content);
    if (!media.length) { if (body.length) fault(7, 'a body where the document has none'); }
    else {
      const key = media.includes(ct) ? ct : media.includes('*/*') && ct ? '*/*' : null;
      if (!key) fault(7, `Content-Type \`${ct}\`, the document says ${media.join(', ')}`);
      else if (key.endsWith('json')) {
        const value = json();
        if (value === undefined) fault(3, 'the body is no JSON');
        else for (const e of full(content[key].schema, value, '$')) fault(line.status < 400 || line.op === 'GET /readyz' ? 3 : 4, e);
      }
    }
    for (const name of Object.keys(response.headers ?? {})) {
      if (!(name.toLowerCase() in headers)) fault(7, `the documented header ${name} is not sent`);
    }
  }
  const readiness = line.op === 'GET /readyz' && line.status === 503;
  if (line.status >= 400 && !readiness) {
    if (ct !== 'application/problem+json') fault(4, `Content-Type \`${ct}\` of an error`);
    const p = json();
    if (!p || kind(p) !== 'object') fault(4, 'an error without a problem document');
    else {
      for (const e of full({ $ref: '#/components/schemas/Problem' }, p, '$')) fault(4, e);
      if (p.type !== `urn:kage:problem:${p.code}`) fault(4, `type ${p.type} for code ${p.code}`);
      if (!p.title) fault(4, 'no title');
      if (p.status !== line.status) fault(4, `member status ${p.status}`);
      if (typeof p.detail !== 'string') fault(4, 'no detail');
      if (p.request_id !== rid) fault(4, 'request_id is not the X-Request-Id');
      for (const k of Object.keys(p)) if (!MEMBERS.has(k)) fault(5, `member \`${k}\` (=${JSON.stringify(p[k]).slice(0, 40)}) no document names`);
      if (/\b(\d{1,3}\.){3}\d{1,3}\b/.test(JSON.stringify(p)) && !line.label.includes('address')) fault(5, 'an address in a problem');
    }
    if (line.status === 429) {
      const after = headers['retry-after'];
      if (!after || !/^\d+$/.test(after)) fault(12, 'a 429 without Retry-After in seconds');
      if (p && p.retry_after_s === undefined) fault(12, 'a 429 without retry_after_s');
    }
    if (line.status === 401 && headers['www-authenticate'] !== 'Bearer realm="kage"') fault(8, `WWW-Authenticate is ${headers['www-authenticate']}`);
    if (line.status === 405 && !headers.allow) fault(18, 'a 405 without Allow (RFC 9110 15.5.6)');
  }
}

for (const [key, f] of faults) console.log(`FAULT\t${key}\t${f.count}\t${clean(f.label)}\t${f.excerpt}`);
for (const [path, item] of Object.entries(doc.paths)) {
  for (const [method, operation] of Object.entries(item)) {
    for (const status of Object.keys(operation.responses)) {
      const op = `${method.toUpperCase()} ${path}`;
      console.log(seen.has(`${op}\t${status}`) ? `SEEN\t${op}\t${status}` : `NOTSEEN\t${op}\t${status}`);
    }
  }
}
console.log(`DONE\t${held}`);
JS
chmod -R a+rX "$X"

validator() {
    chmod -R a+rX "$1"
    docker run --rm --label qa3 --network none --volume "$1:/x:ro" --entrypoint node kage-browser-chromium:dev /x/validate.mjs /x "$2" 2>&1
}

# --- the validator can fail -------------------------------------------------

mkdir -p "$X/self"
cp "$X/openapi.json" "$X/validate.mjs" "$X/self/"
RID=0199c1f2-6b7a-7c3e-9d41-000000000001
doctored() { # n op status body
    printf 'HTTP/1.1 %s X\r\ncontent-type: %s\r\nx-request-id: %s\r\n\r\n' "$3" "$([ "$3" -lt 400 ] && echo application/json || echo application/problem+json)" "$RID" > "$X/self/$1.head"
    printf '%s' "$4" > "$X/self/$1.body"
    jq -nc --argjson n "$1" --arg op "$2" --argjson status "$3" '{n: $n, op: $op, status: $status, want: "", label: "doctored", method: "GET", path: "/", mine: "x", bare: false}' >> "$X/self/index.jsonl"
}
doctored 1 "GET /healthz" 200 '{"status":"ok","extra":1}'
doctored 2 "GET /healthz" 200 '{}'
doctored 3 "GET /healthz" 200 '{"status":"fine"}'
doctored 4 "GET /healthz" 418 '{}'
doctored 5 "GET /v1/jobs" 200 '{"jobs":[{"id":"no"}],"next_cursor":7}'
doctored 6 "GET /v1/jobs" 401 "{\"type\":\"urn:kage:problem:invalid_key\",\"title\":\"t\",\"status\":401,\"detail\":\"d\",\"code\":\"invalid_key\",\"request_id\":\"$RID\",\"secret\":1}"
SELF="$(validator "$X/self" 0)"
caught() { if grep -qF "$2" <<< "${SELF}"; then pass "the validator sees $1"; else fail "the validator sees $1" "${SELF:0:2500}"; fi; }
must caught "an extra member" 'member the schema does not name'
must caught "a missing member" 'required member `status`'
must caught "a wrong enum value" 'is not in the enum'
must caught "a status of no one" 'does not list this status'
must caught "a nested fault" 'is no uuid'
must caught "a problem member no document names" 'member `secret`'
must caught "a 401 without its header" 'WWW-Authenticate is'

# --- the world ----------------------------------------------------------------

up KAGE__SERVER__REQUESTS_PER_MINUTE=0 KAGE__SERVER__BODY_READ_TIMEOUT=3s KAGE__SERVER__REQUEST_TIMEOUT=10s \
    KAGE__SCHEDULER__SYNC_WALL_TIME=30s KAGE__SESSIONS__MAX_OPEN_PER_KEY=2 KAGE__JOBS__MAX_OPEN_PER_KEY=4 \
    KAGE__JOBS__MAX_OPEN_CARRIED_PER_KEY=1 \
    KAGE_E2E_PATIENCE_MIN=1s KAGE_E2E_PATIENCE_MEDIAN=2s KAGE_E2E_PATIENCE_P95=3s KAGE_E2E_PATIENCE_MAX=5s || exit 3
ready 180
BASE="$(base)"
BIG="$(client)"
TOKEN="${BIG}"

# req <operation|-> <wanted "status [code]"|''> <label> <method> <path> [curl args]
# The token is TOKEN ('' sends none). Leaves STATUS, BODY, HEADERS, LAST.
req() {
    local op="$1" want="$2" label="$3" method="$4" path="$5" n
    shift 5
    if [ -n "${SLOT:-}" ]; then n="${SLOT}"; else N=$((N + 1)); n="${N}"; fi
    LAST="${n}"
    local a=(--silent --path-as-is --globoff --max-time "${MT:-100}" --dump-header "$X/$n.head" --output "$X/$n.body" --write-out '%{http_code}' --header "X-Request-Id: ${MINE}")
    if [ -n "${TOKEN-}" ]; then a+=(--header "Authorization: Bearer ${TOKEN}"); fi
    if [ "${method}" = HEAD ]; then a+=(--head); else a+=(--request "${method}"); fi
    : > "$X/$n.body"
    : > "$X/$n.head"
    STATUS="$(curl "${a[@]}" "$@" "${BASE}${path}" 2> /dev/null)" || true
    BODY="$(head -c 400000 "$X/$n.body" | tr -d '\000')"
    HEADERS="$(tr -d '\r' < "$X/$n.head")"
    jq -nc --argjson n "$n" --arg op "$op" --arg want "$want" --arg label "$label" --arg method "$method" --arg path "${path:0:160}" \
        --argjson status "$((10#${STATUS:-0}))" --arg mine "${MINE}" --argjson bare "${BARE:-false}" \
        '{n: $n, op: $op, want: $want, label: $label, method: $method, path: $path, status: $status, mine: $mine, bare: $bare}' >> "$X/index.jsonl"
}
# post <operation> <wanted> <label> <path> <json> [curl args]
post() {
    local op="$1" want="$2" label="$3" path="$4" json="$5"
    shift 5
    req "$op" "$want" "$label" POST "$path" --header 'Content-Type: application/json' --data-binary "$json" "$@"
}
get_() { local op="$1" want="$2" label="$3" path="$4"; shift 4; req "$op" "$want" "$label" GET "$path" "$@"; }
# stall <operation> <label> <method> <path> <token>: a body that never comes (11).
stall() {
    local n port="${BASE##*:}"
    N=$((N + 1)); n="${N}"
    : > "$X/$n.raw"
    if exec 3<> "/dev/tcp/127.0.0.1/${port}"; then
        printf '%s %s HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer %s\r\nContent-Type: application/json\r\nContent-Length: 10\r\nX-Request-Id: %s\r\nConnection: close\r\n\r\n' \
            "$3" "$4" "$5" "${MINE}" >&3
        timeout 15 cat <&3 > "$X/$n.raw"
        exec 3>&-
    fi
    sed -n '1,/^\r$/p' "$X/$n.raw" > "$X/$n.head"
    sed '1,/^\r$/d' "$X/$n.raw" > "$X/$n.body"
    local status
    status="$(head -n 1 "$X/$n.head" | awk '{print $2}')"
    jq -nc --argjson n "$n" --arg op "$1" --arg label "$2" --arg method "$3" --arg path "$4" --argjson status "$((10#${status:-0}))" --arg mine "${MINE}" \
        '{n: $n, op: $op, want: "408 request_timeout", label: $label, method: $method, path: $path, status: $status, mine: $mine, bare: false}' >> "$X/index.jsonl"
}
j() { jq -r "$1" <<< "${BODY}" 2> /dev/null; }
header_of() { sed -n "s/^$1: *//Ip" <<< "${HEADERS}" | head -n 1; }
took() { note "$1: HTTP ${STATUS} $(j '[.outcome, .reason, .code, .state] | map(select(. != null)) | join(" ")' | head -n 1)"; }

FAULTED=''
JUDGED=0
ANSWERS=0
judge() {
    local report kind a b c d e
    report="$(validator "$X" "${JUDGED}")"
    if ! grep -q $'^DONE\t' <<< "${report}"; then fail "the validator ran to its end" "$(head -c 2000 <<< "${report}" | redact)"; return; fi
    while IFS=$'\t' read -r kind a b c d e; do
        case "${kind}" in
        FAULT) FAULTED+=" $a "; fail "$a: $b (x$c)" "$d | $e" ;;
        DONE) ANSWERS=$((ANSWERS + a)) ;;
        esac
    done <<< "${report}"
    NOTSEEN="$(grep $'^NOTSEEN\t' <<< "${report}" | cut -f 2,3)"
    JUDGED="${N}"
}

# --- the public operations, and what is no operation ---------------------------

TOKEN='' req "GET /healthz" 200 "healthz" GET /healthz
TOKEN='' req "GET /readyz" 200 "readyz when ready" GET /readyz
TOKEN='' get_ - 200 "the served document" /openapi.json
equal "1: the served document is the committed one" \
    "$(jq -S . <<< "${BODY}" | sha256sum)" "$(jq -S . "$X/openapi.json" | sha256sum)"
note "version of the document: $(j .info.version)"
TOKEN='' get_ - "404 not_found" "an unknown path, no key" /v1/nothing
get_ - "404 not_found" "an unknown path" /v1/jobs/
get_ - "404 not_found" "the root" /
req - "405 method_not_allowed" "POST on healthz" POST /healthz
req - "405 method_not_allowed" "PATCH on the document" PATCH /openapi.json
req - "" "DELETE on fetch, with a key" DELETE /v1/fetch
note "18: DELETE /v1/fetch with a key: ${STATUS}"
TOKEN='' req - "" "DELETE on fetch, no key" DELETE /v1/fetch
note "18: DELETE /v1/fetch without a key: ${STATUS}"
req - "" "PUT on a job" PUT "/v1/jobs/${NOID}"
req - "" "OPTIONS on fetch" OPTIONS /v1/fetch
note "18: OPTIONS /v1/fetch: ${STATUS}"
TOKEN='' req - "" "HEAD on healthz" HEAD /healthz
note "HEAD /healthz: ${STATUS}"

# --- keys ----------------------------------------------------------------------

# mk_key <name> <scopes json> [more members]: leaves KEY and KEY_ID.
mk_key() {
    post "POST /v1/admin/keys" 201 "a key: $1" /v1/admin/keys "{\"name\":\"$1\",\"scopes\":$2${3:+,$3}}"
    KEY="$(j '.token // empty')"
    KEY_ID="$(j '.key.id // empty')"
}
TOKEN="$(admin)"
mk_key adm '["admin"]' '"requests_per_minute":100000,"max_concurrent":64'
ADM="${KEY}"
equal "15: a key's creation says Cache-Control: no-store" "$(header_of cache-control | grep -c no-store)" 1
TOKEN="${ADM}"
mk_key root '["fetch","jobs","crawl","sessions","admin"]' '"requests_per_minute":100000,"max_concurrent":64'
ROOT="${KEY}"
mk_key narrow '["crawl"]' '"requests_per_minute":100000'
NARROW="${KEY}"
mk_key off '["fetch"]'
OFF="${KEY}"
req "DELETE /v1/admin/keys/{id}" 200 "disable a key" DELETE "/v1/admin/keys/${KEY_ID}"
OFF_ID="${KEY_ID}"
[ -n "${ADM}" ] && [ -n "${ROOT}" ] && [ -n "${NARROW}" ] && [ -n "${OFF}" ] || { fail "the keys were made" "HTTP ${STATUS}"; finish; }

# --- the layers around every operation ------------------------------------------

jq -r '.paths | to_entries[] | .key as $p | .value | to_entries[]
    | [(.key | ascii_upcase), $p, (if (.value.security // []) | length > 0 then .value.security[0].api_key[0] else "-" end),
       (if .value.requestBody then "body" else "-" end)] | @tsv' "$X/openapi.json" > "$X/operations"
note "operations in the document: $(wc -l < "$X/operations")"
# filled <path template> <id>: the path with ids nobody has.
filled() {
    local p="$1"
    case "$p" in
    /v1/artifacts/*) p="${p/\{id\}/art_$2}" ;;
    /v1/sessions/*) p="${p/\{id\}/nosuch}" ;;
    *) p="${p/\{id\}/$2}" ;;
    esac
    p="${p/\{domain\}/example.org}"
    p="${p/\{site\}/page-b.test}"
    echo "$p"
}
LONG="$(printf 'a%.0s' $(seq 1 9000))"
PAD="$(printf 'a%.0s' $(seq 1 17000))"
MANY=()
for i in $(seq 1 70); do MANY+=(--header "X-N${i}: 1"); done

while IFS=$'\t' read -r method tmpl scope body; do
    op="${method} ${tmpl}"
    path="$(filled "${tmpl}" "${NOID}")"
    case "${scope}" in admin) own="${ADM}" ;; *) own="${BIG}" ;; esac
    TOKEN="${own}"
    req "${op}" "414 uri_too_long" "9: a long target" "${method}" "${path}?q=${LONG}"
    req "${op}" "431 headers_too_large" "9: a long header" "${method}" "${path}" --header "X-Pad: ${PAD}"
    req "${op}" "431 headers_too_large" "9: 70 headers" "${method}" "${path}" "${MANY[@]}"
    req "${op}" "413 payload_too_large" "9: a Content-Length of 2 MB" "${method}" "${path}" --header 'Content-Length: 2000000'
    if [ "${scope}" != - ]; then
        TOKEN='' req "${op}" "401 missing_key" "8: no key" "${method}" "${path}"
        TOKEN="kage_00000000000000000000000000000000_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" req "${op}" "401 invalid_key" "8: a wrong key" "${method}" "${path}"
        TOKEN="${OFF}" req "${op}" "401 key_disabled" "8: a disabled key" "${method}" "${path}"
        TOKEN="${NARROW}" req "${op}" "403 scope_missing" "8: a key without the scope" "${method}" "${path}"
    fi
    case "${tmpl}" in *\{*)
        bad="$(sed -E 's/\{[a-z]+\}/%ff/' <<< "${tmpl}")"
        req "${op}" "400 invalid_request" "10: %ff in the path" "${method}" "${bad}" --header 'Content-Type: application/json' --data-binary '{}'
        ;;
    esac
    if [ "${body}" = body ]; then
        req "${op}" "415 unsupported_media_type" "10: text/plain" "${method}" "${path}" --header 'Content-Type: text/plain' --data-binary '{}'
        req "${op}" "400 invalid_request" "10: broken JSON" "${method}" "${path}" --header 'Content-Type: application/json' --data-binary '{'
        req "${op}" "422 validation_failed" "10: an array for an object" "${method}" "${path}" --header 'Content-Type: application/json' --data-binary '[]'
        req "${op}" "422 validation_failed" "10: an unknown member" "${method}" "${path}" --header 'Content-Type: application/json' --data-binary '{"nope":1}'
        stall "${op}" "11: a body that never comes" "${method}" "${path}" "${own}"
    fi
done < "$X/operations"
# Beyond twice the limit: the HTTP layer's own empty answer.
HUGE="${PAD}${PAD}"
BARE=true req "GET /healthz" 431 "9: a head beyond twice the limit" GET /healthz --header "X-Pad: ${HUGE}"
# A body sent to an operation that takes none, and one that never comes there.
req "GET /v1/jobs" 200 "a body on a GET" GET /v1/jobs --header 'Content-Type: application/json' --data-binary '{"x":1}'

# Query parameters that cannot be read, and ids that are none (10, 17).
TOKEN="${BIG}"
for q in 'limit=abc' 'cursor=zzz'; do
    get_ "GET /v1/jobs" "422 validation_failed" "10: ${q}" "/v1/jobs?${q}"
    get_ "GET /v1/jobs/{id}/items" "422 validation_failed" "10: ${q}" "/v1/jobs/${NOID}/items?${q}"
    TOKEN="${ADM}" get_ "GET /v1/admin/audit" "422 validation_failed" "10: ${q}" "/v1/admin/audit?${q}"
done
get_ "GET /v1/jobs" "" "limit=0" "/v1/jobs?limit=0"
get_ "GET /v1/jobs" "" "limit=100000" "/v1/jobs?limit=100000"
get_ "GET /v1/jobs/{id}/items" "422 validation_failed" "10: results=maybe" "/v1/jobs/${NOID}/items?results=maybe"
TOKEN="${ADM}"
get_ "GET /v1/admin/audit" "" "limit=0" "/v1/admin/audit?limit=0"
get_ "GET /v1/admin/personas" "422 validation_failed" "10: state=zzz" "/v1/admin/personas?state=zzz"
get_ "GET /v1/admin/personas" "422 validation_failed" "10: all=maybe" "/v1/admin/personas?all=maybe"
get_ "GET /v1/admin/personas/{id}" "422 validation_failed" "10: fingerprint=maybe" "/v1/admin/personas/${NOID}?fingerprint=maybe"
get_ "GET /v1/admin/proxies" "422 validation_failed" "10: all=maybe" "/v1/admin/proxies?all=maybe"
for id in zzz "${NOID}"; do
    TOKEN="${BIG}"
    get_ "GET /v1/results/{id}" "404 result_not_found" "17: ${id}" "/v1/results/${id}"
    get_ "GET /v1/artifacts/{id}" "404 artifact_not_found" "17: ${id}" "/v1/artifacts/${id}"
    get_ "GET /v1/jobs/{id}" "404 job_not_found" "17: ${id}" "/v1/jobs/${id}"
    get_ "GET /v1/jobs/{id}/items" "404 job_not_found" "17: ${id}" "/v1/jobs/${id}/items"
    req "POST /v1/jobs/{id}/cancel" "404 job_not_found" "17: ${id}" POST "/v1/jobs/${id}/cancel"
    TOKEN="${ADM}"
    get_ "GET /v1/admin/personas/{id}" "404 persona_not_found" "17: ${id}" "/v1/admin/personas/${id}"
    req "POST /v1/admin/personas/{id}/retire" "404 persona_not_found" "17: ${id}" POST "/v1/admin/personas/${id}/retire"
    req "POST /v1/admin/personas/{id}/regenerate" "404 persona_not_found" "17: ${id}" POST "/v1/admin/personas/${id}/regenerate"
    post "POST /v1/admin/personas/{id}/selftest" "404 persona_not_found" "17: ${id}" "/v1/admin/personas/${id}/selftest" '{}'
    req "POST /v1/admin/proxies/{id}/health" "404 proxy_not_found" "17: ${id}" POST "/v1/admin/proxies/${id}/health"
    req "POST /v1/admin/proxies/{id}/replace" "404 proxy_not_found" "17: ${id}" POST "/v1/admin/proxies/${id}/replace"
    req "DELETE /v1/admin/keys/{id}" "404 key_not_found" "17: ${id}" DELETE "/v1/admin/keys/${id}"
    req "POST /v1/admin/keys/{id}/rotate" "404 key_not_found" "17: ${id}" POST "/v1/admin/keys/${id}/rotate"
done

# --- fetch, results, artifacts -----------------------------------------------------

TEXT='The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.'
html() { echo "<!doctype html><html lang=\\\"en\\\"><head><title>$1</title></head><body><main><h1>$1</h1><p>${TEXT}</p>$2</main></body></html>"; }
page "{\"path\":\"/58/a\",\"body\":\"$(html A '<p><a href=\"/58/b\">the next page</a></p>')\"}"
page "{\"path\":\"/58/b\",\"body\":\"$(html B '<p><a href=\"/58/c\">the next page</a></p>')\"}"
page "{\"path\":\"/58/c\",\"body\":\"$(html C '')\"}"
page "{\"path\":\"/58/form\",\"body\":\"$(html Form '<form><input id=\"name\"> <select id=\"kind\"><option value=\"a\">a</option><option value=\"b\">b</option></select></form><p><a id=\"go\" href=\"/58/a\">go</a></p>')\"}"
page "{\"path\":\"/58/forbidden\",\"status\":403,\"body\":\"$(html Forbidden '')\"}"
page "{\"path\":\"/58/limited\",\"status\":429,\"headers\":{\"retry-after\":\"20\",\"content-type\":\"text/html\"},\"body\":\"$(html Limited '')\"}"
page '{"path":"/58/private","status":302,"headers":{"location":"http://10.0.0.1/"},"body":""}'
page '{"path":"/58/loop","status":302,"headers":{"location":"/58/loop"},"body":""}'
page "{\"path\":\"/58/json\",\"headers\":{\"content-type\":\"application/json\"},\"body\":\"{\\\"a\\\":1}\"}"
page "{\"path\":\"/58/cookie\",\"headers\":{\"content-type\":\"text/html\",\"set-cookie\":\"seen=1; Path=/\"},\"body\":\"$(html Cookie '')\"}"
page "{\"path\":\"/58/slow\",\"delay_ms\":45000,\"body\":\"$(html Slow '')\"}"
page "{\"path\":\"/58/wait\",\"delay_ms\":12000,\"body\":\"$(html Wait '')\"}"
A=http://page-a.test:8091/58
B=http://page-b.test:8091/58

ARTIFACTS=0
BARE_ARTIFACTS=''
# fetched <label> [token]: after a 200 of a fetch: its result, its artifacts.
fetched() {
    took "$1"
    local id arts one tok="${2:-${BIG}}" answer="${BODY}"
    id="$(jq -r '.id // empty' <<< "${answer}")"
    [ -n "${id}" ] && [ "${STATUS}" = 200 ] || return 0
    TOKEN="${tok}" get_ "GET /v1/results/{id}" 200 "result of $1" "/v1/results/${id}"
    arts="$(jq -r '[.. | strings | select(test("^art_"))] | unique[]' <<< "${answer}")"
    for one in ${arts}; do
        TOKEN="${tok}" get_ "GET /v1/artifacts/{id}" 200 "an artifact of $1" "/v1/artifacts/${one}"
        ARTIFACTS=$((ARTIFACTS + 1))
        if [ "$(header_of x-content-type-options)" != nosniff ] || ! header_of content-security-policy | grep -q sandbox; then
            BARE_ARTIFACTS+="$1: $(header_of content-type) "
        fi
        TOKEN="${tok}" get_ "GET /v1/artifacts/{id}" 200 "the same, gzip taken, of $1" "/v1/artifacts/${one}" --header 'Accept-Encoding: gzip'
    done
    BODY="${answer}"
}
f() { post "POST /v1/fetch" "${3:-200}" "$1" /v1/fetch "$2"; }

TOKEN="${BIG}" # the loop above left the admin key
f "level 0" "{\"url\":\"${A}/a\",\"level\":0,\"include\":[\"raw\",\"headers\",\"extract\"]}"
equal "the level 0 page was read" "$(j .outcome)" ok
fetched "level 0"
f "level 0 json" "{\"url\":\"${A}/json\",\"level\":0,\"include\":[\"raw\",\"extract\"]}"
fetched "level 0 json"
f "level 0 POST" "{\"url\":\"${A}/a\",\"level\":0,\"method\":\"POST\",\"body\":\"x=1\",\"headers\":{\"content-type\":\"application/x-www-form-urlencoded\"}}"
fetched "level 0 POST"
f "level 1" "{\"url\":\"${A}/cookie\",\"level\":1,\"persona\":{\"engines\":[\"firefox\"]},\"include\":[\"raw\",\"headers\"]}"
equal "the level 1 page was read" "$(j .outcome)" ok
fetched "level 1"
ALL='["dom","raw","headers","extract","xhr","screenshot","pdf","console"]'
for engine in chromium firefox; do
    f "level 2 ${engine}" "{\"url\":\"${SITE}/listing\",\"level\":2,\"persona\":{\"engines\":[\"${engine}\"]},\"include\":${ALL},\"pdf\":{\"format\":\"a4\",\"landscape\":true},\"screenshot\":{\"full_page\":true},\"timeout_ms\":60000}"
    equal "the level 2 page was read by ${engine}" "$(j .outcome)" ok
    fetched "level 2 ${engine}"
done
f "level 3" "{\"url\":\"${A}/a\",\"level\":3,\"include\":[\"dom\",\"screenshot\"],\"behavior\":{\"scroll_depth\":0.3},\"wait\":{\"until\":\"load\"}}"
fetched "level 3"
f "level 3 extract" "{\"url\":\"${B}/b\",\"level\":3,\"include\":[\"extract\",\"xhr\"]}"
fetched "level 3 extract"
f "a download" "{\"url\":\"${SITE}/download\",\"level\":2,\"include\":[\"dom\"],\"persona\":{\"engines\":[\"chromium\"]},\"timeout_ms\":60000}"
fetched "a download"
for level in 0 2; do
    f "a 403 at ${level}" "{\"url\":\"http://page-c.test:8091/58/forbidden\",\"level\":${level}}"
    fetched "a 403 at ${level}"
    f "a 429 at ${level}" "{\"url\":\"http://page-d.test:8091/58/limited\",\"level\":${level},\"max_retries\":0}"
    fetched "a 429 at ${level}"
    f "a redirect to a private address at ${level}" "{\"url\":\"${B}/private\",\"level\":${level}}"
    fetched "a redirect to a private address at ${level}"
    f "a redirect loop at ${level}" "{\"url\":\"${B}/loop\",\"level\":${level},\"max_retries\":0}"
    fetched "a redirect loop at ${level}"
done
f "cache, first" "{\"url\":\"${B}/c\",\"level\":0,\"cache_ttl_s\":600}"
fetched "cache, first"
f "cache, again" "{\"url\":\"${B}/c\",\"level\":0,\"cache_ttl_s\":600}"
equal "the second was served from the cache" "$(j .cached)" true
fetched "cache, again"
f "cache of a browser page" "{\"url\":\"${B}/a\",\"level\":2,\"cache_ttl_s\":600,\"include\":[\"dom\",\"screenshot\"]}"
f "cache of a browser page, again" "{\"url\":\"${B}/a\",\"level\":2,\"cache_ttl_s\":600,\"include\":[\"dom\",\"screenshot\"]}"
fetched "cached browser page"
f "truncated" "{\"url\":\"${B}/a\",\"level\":0,\"max_body_bytes\":64,\"include\":[\"raw\",\"extract\"]}"
fetched "truncated"
TOKEN="${ROOT}" f "admin's fetch at 0" "{\"url\":\"${B}/b\",\"level\":0}"
fetched "admin's fetch at 0" "${ROOT}"
TOKEN="${ROOT}" f "admin's fetch at 3" "{\"url\":\"${B}/c\",\"level\":3}"
fetched "admin's fetch at 3" "${ROOT}"
equal "3: the artifacts were asked for" "$([ "${ARTIFACTS}" -ge 8 ] && echo yes || echo "${ARTIFACTS}")" yes
equal "7: every artifact came with nosniff and a sandboxing CSP" "${BARE_ARTIFACTS}" ''
TOKEN="${BIG}"

# What cannot be made as asked (17).
refused() { post "POST /v1/fetch" "$1" "17: $2" /v1/fetch "$3"; }
refused "422 level_required" "no level" "{\"url\":\"${A}/a\"}"
refused "422 invalid_url" "ftp" '{"url":"ftp://example.org/","level":0}'
refused "422 ssrf_denied" "loopback address" '{"url":"http://127.0.0.1/","level":0}'
refused "422 header_denied" "User-Agent at 1" "{\"url\":\"${A}/a\",\"level\":1,\"headers\":{\"User-Agent\":\"x\"}}"
refused "422 header_invalid" "a header name with a space" "{\"url\":\"${A}/a\",\"level\":0,\"headers\":{\"bad header\":\"x\"}}"
refused "422 timeout_too_short" "100 ms at 2" "{\"url\":\"${A}/a\",\"level\":2,\"timeout_ms\":100}"
refused "422 cache_ttl_too_long" "a year of cache" "{\"url\":\"${A}/a\",\"level\":0,\"cache_ttl_s\":31536000}"
refused "422 invalid_pacing" "a profile nobody has" "{\"url\":\"${A}/a\",\"level\":2,\"pacing\":{\"profile\":\"nope\"}}"
refused "422 level_include_conflict" "dom at 0" "{\"url\":\"${A}/a\",\"level\":0,\"include\":[\"dom\"]}"
refused "422 level_kind_conflict" "xhr kind at 0" "{\"url\":\"${A}/a\",\"level\":0,\"request_kind\":\"xhr\"}"
refused "422 level_needs_http" "POST at 2" "{\"url\":\"${A}/a\",\"level\":2,\"method\":\"POST\"}"
refused "422 session_needs_persona" "a session at 0" "{\"url\":\"${A}/a\",\"level\":0,\"session_id\":\"s\"}"
refused "422 request_kind_needs_referer" "fetch without Referer" "{\"url\":\"${A}/a\",\"level\":1,\"request_kind\":\"fetch\"}"
refused "422 mixed_content" "https page asks http" "{\"url\":\"${A}/a\",\"level\":1,\"request_kind\":\"fetch\",\"headers\":{\"Referer\":\"https://example.org/\"}}"
refused "422 level_unavailable" "level 1 of Chrome alone" "{\"url\":\"${A}/a\",\"level\":1,\"persona\":{\"engines\":[\"chromium\"]}}"
refused "422 header_not_placeable" "a script's odd header" "{\"url\":\"${A}/a\",\"level\":1,\"request_kind\":\"fetch\",\"headers\":{\"Referer\":\"${A}/b\",\"Expect\":\"100-continue\"}}"
note "header_not_placeable case answered: ${STATUS} $(j '[.code, .outcome, .reason] | join(" ")')"
refused "422 invalid_session_id" "an id with a space" "{\"url\":\"${A}/a\",\"level\":2,\"session_id\":\"a b\"}"
refused "422 validation_failed" "a null url" '{"url":null,"level":0}'
refused "422 validation_failed" "behavior at 2" "{\"url\":\"${A}/a\",\"level\":2,\"behavior\":{\"scroll_depth\":0.5}}"
refused "404 session_not_found" "a session never opened" "{\"url\":\"${A}/a\",\"level\":2,\"session_id\":\"never\"}"
printf '  page-f.test: { min_level: 3 }\n' | add_rules > /dev/null
refused "422 level_below_policy" "under the floor" '{"url":"http://page-f.test:8091/58/a","level":0}'

# 202, the result that runs, jobs_limited, the carried job (14).
f "14: a slow page, carried" '{"url":"http://page-e.test:8091/58/slow","level":0,"timeout_ms":90000}' 202
took "a slow page"
CARRIED="$(j '.id // empty')"
CARRIER="$(j '.job_id // empty')"
get_ "GET /v1/results/{id}" 202 "14: a result that runs" "/v1/results/${CARRIED}"
post "POST /v1/fetch" "429 jobs_limited" "12: one carried fetch is open" /v1/fetch "{\"url\":\"${A}/a\",\"level\":0}"
get_ "GET /v1/jobs/{id}" 200 "the carried job" "/v1/jobs/${CARRIER}"
get_ "GET /v1/jobs/{id}/items" 200 "its item" "/v1/jobs/${CARRIER}/items"
job_end "${CARRIER}" 120
get_ "GET /v1/results/{id}" 200 "the carried result" "/v1/results/${CARRIED}"
took "the carried result"
get_ "GET /v1/jobs/{id}/items" 200 "its item, ended" "/v1/jobs/${CARRIER}/items"
f "14: a slow page, to be cancelled" '{"url":"http://page-e.test:8091/58/slow","level":0,"timeout_ms":90000}' 202
CARRIED="$(j '.id // empty')"
CARRIER="$(j '.job_id // empty')"
req "POST /v1/jobs/{id}/cancel" 200 "cancel the carried job" POST "/v1/jobs/${CARRIER}/cancel"
job_end "${CARRIER}" 120
get_ "GET /v1/results/{id}" 200 "the cancelled fetch's result" "/v1/results/${CARRIED}"
took "the cancelled fetch"

# --- sessions -------------------------------------------------------------------------

S="POST /v1/sessions"
post "$S" 201 "an id of the server's" /v1/sessions '{}'
S1="$(j '.id // empty')"
post "$S" 201 "a session with all members" /v1/sessions '{"id":"s-058","persona":{"engines":["firefox"],"countries":["DE"]},"domain":"page-a.test"}'
post "$S" 200 "the same id again" /v1/sessions '{"id":"s-058"}'
post "$S" "409 session_persona_conflict" "17: an open one, excluded" /v1/sessions '{"id":"s-058","persona":{"engines":["chromium"]}}'
post "$S" "429 sessions_limited" "12: a third session of two" /v1/sessions '{"id":"s-third"}'
TOKEN="${ROOT}" post "$S" "409 no_matching_persona" "17: a country nobody is in" /v1/sessions '{"persona":{"countries":["US"]}}'
TOKEN="${ROOT}" post "$S" "422 invalid_session_id" "17: an id with a space" /v1/sessions '{"id":"a b"}'
TOKEN="${ROOT}" post "$S" "422 validation_failed" "17: a domain that is none" /v1/sessions '{"domain":"http://x/"}'
get_ "GET /v1/sessions/{id}" 200 "a session" /v1/sessions/s-058
get_ "GET /v1/sessions/{id}" "422 invalid_session_id" "17: an id with a space" /v1/sessions/a%20b
req "DELETE /v1/sessions/{id}" "422 invalid_session_id" "17: an id with a space" DELETE /v1/sessions/a%20b
f "a fetch in a session" "{\"url\":\"${A}/b\",\"level\":2,\"session_id\":\"s-058\"}"
fetched "a fetch in a session"
post "POST /v1/fetch" "409 session_persona_conflict" "17: the session's persona excluded" /v1/fetch "{\"url\":\"${A}/b\",\"level\":2,\"session_id\":\"s-058\",\"persona\":{\"engines\":[\"chromium\"]}}"
post "POST /v1/jobs" "409 session_persona_conflict" "17: a job against its session" /v1/jobs "{\"type\":\"batch\",\"session_id\":\"s-058\",\"items\":[{\"url\":\"${A}/a\",\"level\":2,\"persona\":{\"engines\":[\"chromium\"]}}]}"
post "POST /v1/jobs" 201 "a batch in a session" /v1/jobs "{\"type\":\"batch\",\"session_id\":\"s-058\",\"urls\":[\"${A}/c\"],\"defaults\":{\"level\":2}}"
INSESSION="$(j '.id // empty')"
job_end "${INSESSION}" 200
get_ "GET /v1/jobs/{id}" 200 "the job of a session" "/v1/jobs/${INSESSION}"
req "DELETE /v1/sessions/{id}" 204 "end a session" DELETE /v1/sessions/s-058
req "DELETE /v1/sessions/{id}" "404 session_not_found" "17: end it again" DELETE /v1/sessions/s-058
get_ "GET /v1/sessions/{id}" "404 session_not_found" "17: an ended session" /v1/sessions/s-058
req "DELETE /v1/sessions/{id}" 204 "end the other" DELETE "/v1/sessions/${S1}"

# --- jobs ------------------------------------------------------------------------------

J="POST /v1/jobs"
BATCH="{\"type\":\"batch\",\"urls\":[\"${A}/a\",\"${B}/b\"],\"defaults\":{\"level\":0,\"include\":[\"raw\",\"headers\",\"extract\"]},\"webhook\":{\"url\":\"${HOOKS}/058\",\"secret\":\"${HOOK_SECRET}\",\"progress_every\":1}}"
post "$J" 201 "13: a batch" /v1/jobs "${BATCH}" --header 'Idempotency-Key: try-058'
J1="$(j '.id // empty')"
equal "13: the 201 says where the job is" "$(header_of location)" "/v1/jobs/${J1}"
post "$J" 200 "13: the same again" /v1/jobs "${BATCH}" --header 'Idempotency-Key: try-058'
equal "13: a replay says so" "$(header_of idempotency-replayed)" true
post "$J" "409 idempotency_key_reused" "13: another body under the key" /v1/jobs "{\"type\":\"batch\",\"urls\":[\"${A}/c\"],\"defaults\":{\"level\":0}}" --header 'Idempotency-Key: try-058'
job_end "${J1}" 120
post "$J" 201 "a batch of browser pages" /v1/jobs "{\"type\":\"batch\",\"defaults\":{\"level\":2},\"items\":[{\"url\":\"${SITE}/listing\",\"include\":[\"dom\",\"xhr\",\"screenshot\",\"pdf\",\"extract\",\"console\",\"headers\",\"raw\"]},{\"url\":\"http://page-c.test:8091/58/forbidden\"},{\"url\":\"${A}/a\",\"level\":3,\"include\":[\"dom\"]}],\"visitors\":1}"
J2="$(j '.id // empty')"
STEPS="{\"action\":\"goto\",\"url\":\"${A}/form\"},{\"action\":\"hover\",\"selector\":\"#name\"},{\"action\":\"type\",\"selector\":\"#name\",\"text\":\"lamp\"},{\"action\":\"select\",\"selector\":\"#kind\",\"value\":\"b\"},{\"action\":\"press\",\"key\":\"Tab\"},{\"action\":\"scroll\",\"depth\":0.5},{\"action\":\"wait_for\",\"selector\":\"#go\"},{\"action\":\"wait_for\",\"ms\":200},{\"action\":\"extract\",\"include\":[\"dom\",\"extract\"]},{\"action\":\"screenshot\"},{\"action\":\"pdf\"},{\"action\":\"click\",\"selector\":\"#go\"},{\"action\":\"back\"},{\"action\":\"assert\",\"selector\":\"#name\"},{\"action\":\"assert\",\"selector\":\"#nothing\",\"timeout_ms\":2000},{\"action\":\"scroll\",\"depth\":1}"
post "$J" 201 "a flow" /v1/jobs "{\"type\":\"flow\",\"level\":2,\"persona\":{\"engines\":[\"chromium\"]},\"include\":[\"dom\",\"headers\",\"screenshot\"],\"timeout_ms\":120000,\"actions\":[${STEPS}],\"webhook\":{\"url\":\"${HOOKS}/058\",\"secret\":\"${HOOK_SECRET}\"}}"
J3="$(j '.id // empty')"
page "{\"path\":\"/sitemap.xml\",\"host\":\"page-d.test\",\"headers\":{\"content-type\":\"application/xml\"},\"body\":\"<?xml version='1.0'?><urlset xmlns='http://www.sitemaps.org/schemas/sitemap/0.9'><url><loc>http://page-d.test:8091/58/c</loc></url></urlset>\"}"
post "$J" 201 "a crawl" /v1/jobs '{"type":"crawl","seeds":["http://page-d.test:8091/58/a"],"max_pages":4,"max_depth":3,"use_sitemaps":true,"sitemaps":["http://page-d.test:8091/sitemap.xml","http://page-d.test:8091/none.xml"],"deny":["/never"],"defaults":{"level":0,"include":["raw","headers","extract"]}}'
J4="$(j '.id // empty')"
for id in "${J2}" "${J3}" "${J4}"; do
    get_ "GET /v1/jobs/{id}" 200 "a job under way" "/v1/jobs/${id}"
    get_ "GET /v1/jobs/{id}/items" 200 "its items under way" "/v1/jobs/${id}/items"
done
for id in "${J2}" "${J3}" "${J4}"; do job_end "${id}" 300; done
for id in "${J1}" "${J2}" "${J3}" "${J4}"; do
    get_ "GET /v1/jobs/{id}" 200 "an ended job" "/v1/jobs/${id}"
    note "job: $(j '"\(.type) \(.state) \(.items | tostring) \(.error)"')"
    get_ "GET /v1/jobs/{id}/items" 200 "its items" "/v1/jobs/${id}/items"
    note "items: $(j '[.items[] | "\(.state):\(.outcome)"] | join(" ")')"
    get_ "GET /v1/jobs/{id}/items" 200 "one item a page" "/v1/jobs/${id}/items?limit=1"
    next="$(j '.next_cursor // empty')"
    [ -z "${next}" ] || get_ "GET /v1/jobs/{id}/items" 200 "the page after" "/v1/jobs/${id}/items?limit=1&cursor=${next}"
    get_ "GET /v1/jobs/{id}/items" 200 "without results" "/v1/jobs/${id}/items?results=false"
    req "POST /v1/jobs/{id}/cancel" 200 "cancel an ended job" POST "/v1/jobs/${id}/cancel"
done
get_ "GET /v1/jobs" 200 "a page of jobs" "/v1/jobs?limit=2"
next="$(j '.next_cursor // empty')"
get_ "GET /v1/jobs" 200 "the page after" "/v1/jobs?limit=2&cursor=${next}"
get_ "GET /v1/jobs" 200 "all jobs" "/v1/jobs?limit=200"
TOKEN="${ROOT}" get_ "GET /v1/jobs/{id}" 200 "an operator reads another key's job" "/v1/jobs/${J1}"
post "$J" 201 "a flow to cancel" /v1/jobs "{\"type\":\"flow\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"${B}/form\"},{\"action\":\"wait_for\",\"ms\":30000,\"timeout_ms\":40000}]}"
J5="$(j '.id // empty')"
flow_there() { [ "$(asked /58/form)" -ge 2 ]; }
until_true 60 "the flow to be cancelled is on its page" flow_there
req "POST /v1/jobs/{id}/cancel" 200 "cancel a running flow" POST "/v1/jobs/${J5}/cancel"
job_end "${J5}" 120
get_ "GET /v1/jobs/{id}/items" 200 "the cancelled flow's items" "/v1/jobs/${J5}/items"
# Advisories: more than a day's reading of one site.
MANYURLS="$(seq 1 400 | sed "s|.*|\"http://page-b.test:8091/58/n&\"|" | paste -sd,)"
post "$J" 201 "a job over a day's reading" /v1/jobs "{\"type\":\"batch\",\"urls\":[${MANYURLS}],\"defaults\":{\"level\":3,\"pacing\":{\"profile\":\"human\"}}}"
J6="$(j '.id // empty')"
note "advisories of it: $(j '.advisories | length')"
get_ "GET /v1/jobs/{id}" 200 "the job with advisories" "/v1/jobs/${J6}"
req "POST /v1/jobs/{id}/cancel" 200 "cancel it" POST "/v1/jobs/${J6}/cancel"
job_end "${J6}" 120

# Refused jobs (17).
no_job() { TOKEN="${4:-${BIG}}" post "$J" "$1" "17: $2" /v1/jobs "$3"; }
no_job "422 level_required" "an item without level" "{\"type\":\"batch\",\"urls\":[\"${A}/a\"]}"
no_job "422 ssrf_denied" "a loopback address" '{"type":"batch","urls":["http://127.0.0.1/"],"defaults":{"level":0}}'
no_job "422 timeout_too_short" "a short item" "{\"type\":\"batch\",\"items\":[{\"url\":\"${A}/a\",\"level\":2,\"timeout_ms\":100}]}"
no_job "422 webhook_origin_not_allowed" "a receiver nobody listed" "{\"type\":\"batch\",\"urls\":[\"${A}/a\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"http://example.org/h\",\"secret\":\"a-secret-of-try-058-only\"}}"
no_job "422 driver_input_denied" "human false" "{\"type\":\"flow\",\"level\":2,\"actions\":[{\"action\":\"goto\",\"url\":\"${A}/a\"},{\"action\":\"click\",\"selector\":\"a\",\"human\":false}]}"
no_job "422 level_below_policy" "a flow under the floor" '{"type":"flow","level":2,"actions":[{"action":"goto","url":"http://page-f.test:8091/58/a"}]}'
no_job "422 header_denied" "a Cookie in a job" "{\"type\":\"batch\",\"items\":[{\"url\":\"${A}/a\",\"level\":0,\"headers\":{\"Cookie\":\"a=b\"}}]}"
no_job "422 validation_failed" "no type" '{}'
no_job "404 session_not_found" "a session never opened" "{\"type\":\"batch\",\"session_id\":\"never\",\"urls\":[\"${A}/a\"],\"defaults\":{\"level\":2}}"
TOKEN="${ADM}" mk_key jobs-only '["jobs"]' '"requests_per_minute":1000'
JOBSKEY="${KEY}"
no_job "403 scope_missing" "a crawl without crawl" "{\"type\":\"crawl\",\"seeds\":[\"${A}/a\"],\"defaults\":{\"level\":0}}" "${JOBSKEY}"
no_job "403 scope_missing" "a session without sessions" "{\"type\":\"batch\",\"session_id\":\"x\",\"urls\":[\"${A}/a\"],\"defaults\":{\"level\":2}}" "${JOBSKEY}"
TOKEN="${ADM}" mk_key fetch-only '["fetch"]'
TOKEN="${KEY}" post "POST /v1/fetch" "403 scope_missing" "8: a session without sessions" /v1/fetch "{\"url\":\"${A}/a\",\"level\":2,\"session_id\":\"x\"}"
HELD_JOBS=()
for i in 1 2 3 4; do
    TOKEN="${JOBSKEY}" post "$J" 201 "open job ${i} of 4" /v1/jobs "{\"type\":\"batch\",\"urls\":[\"http://page-e.test:8091/58/wait?${i}\"],\"defaults\":{\"level\":0}}"
    HELD_JOBS+=("$(j '.id // empty')")
done
TOKEN="${JOBSKEY}" post "$J" "429 jobs_limited" "12: a fifth open job" /v1/jobs "{\"type\":\"batch\",\"urls\":[\"${A}/a\"],\"defaults\":{\"level\":0}}"
for id in "${HELD_JOBS[@]}"; do TOKEN="${JOBSKEY}" req "POST /v1/jobs/{id}/cancel" 200 "cancel an open job" POST "/v1/jobs/${id}/cancel"; done
TOKEN="${BIG}"

# What the webhooks carried is a JobView (the runbook: "what GET shows").
flow_told() { [ "$(hooks_seen | jq --arg id "${J3}" '[.[] | select(.body.job.id == $id)] | length')" -ge 1 ]; }
until_true 60 "a delivery of the flow's end came" flow_told
HOOKED="$(hooks_seen)"
count="$(jq 'length' <<< "${HOOKED}")"
note "deliveries: ${count}: $(jq -r '[.[].event] | unique | join(" ")' <<< "${HOOKED}")"
for i in $(seq 0 $((${count:-0} - 1))); do
    N=$((N + 1))
    jq -c ".[$i].body.job" <<< "${HOOKED}" > "$X/$N.body"
    jq -nc --argjson n "$N" '{n: $n, kind: "schema", schema: "JobView", op: "-", status: 0, label: "the job of a webhook delivery", method: "POST", path: "webhook"}' >> "$X/index.jsonl"
done

# --- policies, admin reads ------------------------------------------------------------

get_ "GET /v1/policies/domains/{domain}" 200 "the defaults" /v1/policies/domains/example.org
get_ "GET /v1/policies/domains/{domain}" 200 "a rule" /v1/policies/domains/page-f.test
get_ "GET /v1/policies/domains/{domain}" 200 "a site that was asked" /v1/policies/domains/page-d.test
get_ "GET /v1/policies/domains/{domain}" "422 validation_failed" "17: a wildcard" '/v1/policies/domains/*.example.org'
TOKEN="${ADM}"
get_ "GET /v1/admin/pool" 200 "the pool" /v1/admin/pool
get_ "GET /v1/admin/proxies" 200 "the proxies" /v1/admin/proxies
get_ "GET /v1/admin/proxies" 200 "all proxies" "/v1/admin/proxies?all=true"
PROXIES="$(j '.proxies[].id')"
PROXY="$(head -n 1 <<< "${PROXIES}")"
get_ "GET /v1/admin/personas" 200 "the personas" /v1/admin/personas
PERSONAS="$(j '.personas[].id')"
FIRE="$(j '[.personas[] | select(.engine == "firefox")][0].id // empty')"
CHROME="$(j '[.personas[] | select(.engine == "chromium")][0].id // empty')"
get_ "GET /v1/admin/personas" 200 "by state" "/v1/admin/personas?state=cooling"
for one in ${PERSONAS}; do
    get_ "GET /v1/admin/personas/{id}" 200 "a persona" "/v1/admin/personas/${one}"
    get_ "GET /v1/admin/personas/{id}" 200 "with fingerprint" "/v1/admin/personas/${one}?fingerprint=true"
done
for one in ${PROXIES}; do MT=90 req "POST /v1/admin/proxies/{id}/health" 200 "probe a proxy" POST "/v1/admin/proxies/${one}/health"; done
for i in 1 2 3 4; do
    req "POST /v1/admin/sites/{site}/scout" "" "another scout, ${i}" POST /v1/admin/sites/page-d.test/scout
    note "scout ${i}: ${STATUS} $(j '.code // "ok"')"
done
req "POST /v1/admin/sites/{site}/scout" "422 validation_failed" "17: a wildcard" POST '/v1/admin/sites/*.example.org/scout'
req "POST /v1/admin/policies/reload" 200 "reload" POST /v1/admin/policies/reload
cp "$(policies)/domains.yaml" "$X/domains.kept"
echo 'domains: [ {' >> "$(policies)/domains.yaml"
req "POST /v1/admin/policies/reload" "422 validation_failed" "17: a broken policy file" POST /v1/admin/policies/reload
cp "$X/domains.kept" "$(policies)/domains.yaml"
req "POST /v1/admin/policies/reload" 200 "reload, mended" POST /v1/admin/policies/reload

# --- the self-test ------------------------------------------------------------------------

for one in ${CHROME} ${FIRE}; do
    MT=200 post "POST /v1/admin/personas/{id}/selftest" 200 "a self-test" "/v1/admin/personas/${one}/selftest" '{}'
    note "self-test: ${STATUS} $(j '"passed=\(.passed) http=\(.http.verdict) browser=\(.browser.verdict)"')"
done
N=$((N + 1)); FIRST="${N}"
SLOT="${FIRST}" MT=200 post "POST /v1/admin/personas/{id}/selftest" "" "a self-test, first of two" "/v1/admin/personas/${CHROME}/selftest" '{"third_party":false}' &
pid=$!
sleep 1
MT=200 post "POST /v1/admin/personas/{id}/selftest" "" "a self-test while one runs" "/v1/admin/personas/${CHROME}/selftest" '{}'
note "self-test beside another: ${STATUS} $(j '.code // "ok"')"
wait "${pid}"

# --- the limits of a key (12) ----------------------------------------------------------------

mk_key slowkey '["fetch","jobs","sessions"]' '"requests_per_minute":1'
TOKEN="${KEY}" get_ "GET /v1/jobs" 200 "the one request a minute" /v1/jobs
TOKEN="${KEY}" get_ "GET /v1/jobs" "429 rate_limited" "12: the second" /v1/jobs
TOKEN="${KEY}" post "POST /v1/fetch" "429 rate_limited" "12: a fetch past the minute" /v1/fetch "{\"url\":\"${A}/a\",\"level\":0}"
TOKEN="${KEY}" post "POST /v1/sessions" "429 rate_limited" "12: a session past the minute" /v1/sessions '{}'
TOKEN="${ADM}" mk_key slowadm '["admin"]' '"requests_per_minute":1'
TOKEN="${KEY}" get_ "GET /v1/admin/pool" 200 "the one request a minute" /v1/admin/pool
TOKEN="${KEY}" get_ "GET /v1/admin/keys" "429 rate_limited" "12: admin, the second" /v1/admin/keys
TOKEN="${KEY}" get_ "GET /metrics" "429 rate_limited" "12: metrics past the minute" /metrics
TOKEN="${ADM}" mk_key narrowpipe '["fetch"]' '"max_concurrent":1'
PIPE="${KEY}"
N=$((N + 1)); FIRST="${N}"
TOKEN="${PIPE}" SLOT="${FIRST}" post "POST /v1/fetch" 200 "a fetch that holds the one slot" /v1/fetch '{"url":"http://page-e.test:8091/58/wait","level":0}' &
pid=$!
holding() { [ "$(asked /58/wait)" -ge 1 ]; }
until_true 30 "the fetch that holds the slot is at the site" holding
TOKEN="${PIPE}" post "POST /v1/fetch" "429 concurrency_limited" "12: a second in flight" /v1/fetch "{\"url\":\"${A}/a\",\"level\":0}"
wait "${pid}"
TOKEN="${ADM}" mk_key poor '["fetch"]' '"daily_page_budget":1'
POOR="${KEY}"
TOKEN="${POOR}" post "POST /v1/fetch" 200 "the one page of the day" /v1/fetch "{\"url\":\"${A}/a\",\"level\":0}"
TOKEN="${POOR}" post "POST /v1/fetch" "429 budget_exhausted" "12: the second page" /v1/fetch "{\"url\":\"${A}/a\",\"level\":0}"

# --- the books, then what ends things --------------------------------------------------------

books_as "${ROOT}" 200
equal "no /robots.txt was asked" "$({ pages_seen; site_seen; } | grep -c 'robots\.txt')" 0

TOKEN="${ADM}"
hex="${BIG#kage_}"; hex="${hex%%_*}"
BIGID="${hex:0:8}-${hex:8:4}-${hex:12:4}-${hex:16:4}-${hex:20:12}"
P="POST /v1/admin/purge"
post "$P" "422 validation_failed" "17: a before in the future" /v1/admin/purge "{\"key_id\":\"${BIGID}\",\"before\":\"2999-01-01T00:00:00Z\"}"
post "$P" "404 key_not_found" "17: nobody's key" /v1/admin/purge "{\"key_id\":\"${NOID}\"}"
post "$P" 200 "purge up to long ago" /v1/admin/purge "{\"key_id\":\"${BIGID}\",\"before\":\"2001-01-01T00:00:00Z\"}"
post "$P" 200 "purge all" /v1/admin/purge "{\"key_id\":\"${BIGID}\"}"
note "purged: $(j 'tostring')"

# Personas: cooldowns, regenerate, retire, and what a retired one says.
get_ "GET /v1/admin/personas" 200 "before retiring" /v1/admin/personas
CHROME="$(j '[.personas[] | select(.engine == "chromium")][0].id // empty')"
MT=200 req "POST /v1/admin/personas/{id}/regenerate" 200 "regenerate" POST "/v1/admin/personas/${CHROME}/regenerate"
NEW="$(j '.id // empty')"
MT=200 req "POST /v1/admin/personas/{id}/regenerate" "409 conflict" "17: regenerate a retired one" POST "/v1/admin/personas/${CHROME}/regenerate"
MT=200 post "POST /v1/admin/personas/{id}/selftest" "409 conflict" "17: self-test a retired one" "/v1/admin/personas/${CHROME}/selftest" '{}'
req "POST /v1/admin/personas/{id}/retire" 200 "retire a retired one" POST "/v1/admin/personas/${CHROME}/retire"
req "POST /v1/admin/personas/{id}/retire" 200 "retire" POST "/v1/admin/personas/${NEW}/retire"
get_ "GET /v1/admin/personas" 200 "all personas" "/v1/admin/personas?all=true"
get_ "GET /v1/admin/personas/{id}" 200 "a retired persona" "/v1/admin/personas/${CHROME}?fingerprint=true"
for one in ${PROXIES}; do
    MT=90 req "POST /v1/admin/proxies/{id}/replace" "" "replace a proxy" POST "/v1/admin/proxies/${one}/replace"
    note "replace: ${STATUS} $(j '.outcome // .code')"
    break
done

# Keys and the audit trail.
get_ "GET /v1/admin/keys" 200 "the keys" /v1/admin/keys
K="POST /v1/admin/keys"
post "$K" "422 validation_failed" "17: an empty name" /v1/admin/keys '{"name":"","scopes":["fetch"]}'
post "$K" "422 validation_failed" "17: no scopes" /v1/admin/keys '{"name":"x","scopes":[]}'
post "$K" "422 validation_failed" "17: a limit of 0" /v1/admin/keys '{"name":"x","scopes":["fetch"],"requests_per_minute":0}'
post "$K" "422 validation_failed" "17: a name of 101" /v1/admin/keys "{\"name\":\"$(printf 'n%.0s' $(seq 1 101))\",\"scopes\":[\"fetch\"]}"
mk_key turning '["fetch"]' '"daily_page_budget":5'
req "POST /v1/admin/keys/{id}/rotate" 200 "rotate" POST "/v1/admin/keys/${KEY_ID}/rotate"
equal "15: a rotation says Cache-Control: no-store" "$(header_of cache-control | grep -c no-store)" 1
req "DELETE /v1/admin/keys/{id}" 200 "disable" DELETE "/v1/admin/keys/${KEY_ID}"
req "DELETE /v1/admin/keys/{id}" 200 "disable again" DELETE "/v1/admin/keys/${KEY_ID}"
req "POST /v1/admin/keys/{id}/rotate" "409 conflict" "17: rotate a disabled key" POST "/v1/admin/keys/${OFF_ID}/rotate"
get_ "GET /v1/admin/audit" 200 "a page of the trail" "/v1/admin/audit?limit=3"
next="$(j '.next_cursor // empty')"
get_ "GET /v1/admin/audit" 200 "the page after" "/v1/admin/audit?limit=200&cursor=${next}"
get_ "GET /v1/admin/audit" 200 "the newest 200" "/v1/admin/audit?limit=200"
get_ "GET /metrics" 200 "metrics" /metrics
judge

# --- 408: the database answers late ------------------------------------------------------

# every <wanted-for-keyed> <label>: each operation once, side by side, with a
# request it would carry out.
every() {
    local want="$1" label="$2" method tmpl scope body path data w pids=()
    while IFS=$'\t' read -r method tmpl scope body; do
        path="$(filled "${tmpl}" "${NOID}")"
        case "${scope}" in admin) local own="${ADM}" ;; *) local own="${BIG}" ;; esac
        data=''
        case "${method} ${tmpl}" in
        "POST /v1/fetch") data="{\"url\":\"${A}/a\",\"level\":2}" ;;
        "POST /v1/jobs") data="{\"type\":\"batch\",\"urls\":[\"${A}/a\"],\"defaults\":{\"level\":2}}" ;;
        "POST /v1/sessions") data='{}' ;;
        "POST /v1/admin/keys") data='{"name":"late","scopes":["fetch"]}' ;;
        "POST /v1/admin/purge") data="{\"key_id\":\"${NOID}\"}" ;;
        "POST /v1/admin/personas/{id}/selftest") data='{}' ;;
        esac
        case "${3:-} ${tmpl}" in "nodeadline /v1/fetch" | "nodeadline "*selftest | "nodeadline "*/health) continue ;; esac
        w="${want}"
        case "${tmpl}" in
        /healthz) [ -z "${want}" ] || w=200 ;;
        /readyz) [ -z "${want}" ] || w="${READY_WANTED:-}" ;;
        esac
        N=$((N + 1))
        if [ -n "${data}" ]; then
            TOKEN="${own}" SLOT="${N}" MT=45 post "${method} ${tmpl}" "${w}" "${label}" "${path}" "${data}" &
        else
            TOKEN="${own}" SLOT="${N}" MT=45 req "${method} ${tmpl}" "${w}" "${label}" "${method}" "${path}" &
        fi
        pids+=("$!")
    done < "$X/operations"
    wait "${pids[@]}"
}
sql "BEGIN; LOCK TABLE jobs, job_items, requests, results, artifacts, sessions, personas, proxies, audit_events IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep(40); COMMIT;" > "$X/lock.log" 2>&1 &
locker=$!
locked() { [ "$(sql "SELECT count(*) FROM pg_locks WHERE mode = 'AccessExclusiveLock' AND granted")" -ge 5 ]; }
until_true 30 "the tables are locked" locked
if [ "${HELD}" = true ]; then
    every "" "16: the database answers late" nodeadline
    note "under the lock: $(tail -n 40 "$X/index.jsonl" | jq -r 'select(.label == "16: the database answers late") | .status' | sort | uniq -c | tr '\n' ' ')"
fi
sql "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE query LIKE '%pg_sleep(40)%' AND pid <> pg_backend_pid()" > /dev/null 2>&1
wait "${locker}"

# --- 500: the database is broken ------------------------------------------------------------

sql "ALTER TABLE api_keys RENAME TO api_keys_qa3" > /dev/null
while IFS=$'\t' read -r method tmpl scope body; do
    [ "${scope}" != - ] || continue
    TOKEN="${BIG}" req "${method} ${tmpl}" "500 internal" "17: no table of keys" "${method}" "$(filled "${tmpl}" "${NOID}")"
done < "$X/operations"
sql "ALTER TABLE api_keys_qa3 RENAME TO api_keys" > /dev/null
TOKEN="${BIG}" get_ "GET /v1/jobs" 200 "the table is back" /v1/jobs

# --- 503: the database is gone ----------------------------------------------------------------

svc stop postgres > /dev/null 2>&1
READY_WANTED=503 every "503 unavailable" "16: no database"
svc start postgres > /dev/null 2>&1
ready 180

# --- 429 of the API as a whole ------------------------------------------------------------------

setting KAGE__SERVER__REQUESTS_PER_MINUTE=1
recreate kage > /dev/null 2>&1
ready 180
TOKEN="${BIG}" get_ "GET /v1/jobs" 200 "12: the API's one request a minute" /v1/jobs
while IFS=$'\t' read -r method tmpl scope body; do
    case "${scope}" in admin) own="${ADM}" ;; *) own="${BIG}" ;; esac
    want="429 rate_limited"
    [ "${scope}" != - ] || want=200
    TOKEN="${own}" req "${method} ${tmpl}" "${want}" "12: the API's limit" "${method}" "$(filled "${tmpl}" "${NOID}")"
done < "$X/operations"

# --- egress.mode: direct ----------------------------------------------------------------------------

setting KAGE__SERVER__REQUESTS_PER_MINUTE=0 KAGE_E2E_EGRESS_MODE=direct 'KAGE_E2E_PRIVATE_NAMES=["fixture.kage.test","qa.kage.test","page-a.test"]'
if recreate kage > "$X/direct.log" 2>&1; then
    TOKEN="${ADM}"
    req "POST /v1/admin/proxies/{id}/health" "409 conflict" "17: the pool is idle" POST "/v1/admin/proxies/${PROXY}/health"
    note "probe under direct: $(j '"\(.code) \(.reason)"')"
    req "POST /v1/admin/proxies/{id}/replace" "" "replace under direct" POST "/v1/admin/proxies/${PROXY}/replace"
    note "replace under direct: ${STATUS} $(j '.outcome // .code')"
    get_ "GET /v1/admin/pool" 200 "the pool under direct" /v1/admin/pool
    get_ "GET /v1/admin/proxies" 200 "proxies under direct" "/v1/admin/proxies?all=true"
    get_ "GET /v1/admin/personas" 200 "personas under direct" "/v1/admin/personas"
    one="$(j '.personas[0].id // empty')"
    [ -z "${one}" ] || get_ "GET /v1/admin/personas/{id}" 200 "a host persona" "/v1/admin/personas/${one}?fingerprint=true"
    req "POST /v1/admin/sites/{site}/scout" "" "another scout under direct" POST /v1/admin/sites/page-d.test/scout
    TOKEN="${BIG}" post "POST /v1/fetch" 200 "a fetch under direct" /v1/fetch "{\"url\":\"${A}/a\",\"level\":0}"
    took "a fetch under direct"
else
    not_met "the server did not start under direct: $(tail -n 3 "$X/direct.log" | redact | tr '\n' ' ')"
fi

# --- no proxy pool -------------------------------------------------------------------------------------

setting KAGE_E2E_EGRESS_MODE=proxies KAGE__PROXIES__STATIC_LIST=
sql "TRUNCATE proxies, personas CASCADE" > /dev/null
if recreate kage > "$X/nopool.log" 2>&1; then
    none_="503 unavailable"
    TOKEN="${ADM}"
    get_ "GET /v1/admin/pool" "${none_}" "17: no pool" /v1/admin/pool
    for what in retire regenerate; do
        req "POST /v1/admin/personas/{id}/${what}" "${none_}" "17: no pool" POST "/v1/admin/personas/${NOID}/${what}"
    done
    post "POST /v1/admin/personas/{id}/selftest" "${none_}" "17: no pool" "/v1/admin/personas/${NOID}/selftest" '{}'
    for what in health replace; do
        req "POST /v1/admin/proxies/{id}/${what}" "${none_}" "17: no pool" POST "/v1/admin/proxies/${NOID}/${what}"
    done
    req "POST /v1/admin/sites/{site}/scout" "${none_}" "17: no pool" POST /v1/admin/sites/page-a.test/scout
    get_ "GET /v1/admin/proxies" 200 "no proxies" /v1/admin/proxies
    get_ "GET /v1/admin/personas" 200 "no personas" /v1/admin/personas
    TOKEN="${BIG}"
    post "POST /v1/sessions" "${none_}" "17: no pool" /v1/sessions '{}'
    post "POST /v1/jobs" "${none_}" "17: no pool" /v1/jobs "{\"type\":\"batch\",\"urls\":[\"${A}/a\"],\"defaults\":{\"level\":2}}"
    post "POST /v1/fetch" "${none_}" "17: no pool" /v1/fetch "{\"url\":\"${A}/a\",\"level\":2}"
    post "POST /v1/fetch" "" "level 0 with no pool" /v1/fetch "{\"url\":\"${A}/a\",\"level\":0}"
    note "level 0 with no pool: ${STATUS} $(j '[.code, .outcome, .reason] | join(" ")')"
    TOKEN='' req "GET /readyz" "503" "readyz with no pool" GET /readyz
else
    not_met "the server did not start without a provider: $(tail -n 3 "$X/nopool.log" | redact | tr '\n' ' ')"
fi

# --- what came of it -------------------------------------------------------------------------------------

judge
for exp in 2 3 4 5 6 7 8 9 10 11 12 14 16 17 18; do
    case "${FAULTED}" in
    *" ${exp} "*) ;;
    *) pass "${exp}: no fault of this kind in any of the ${ANSWERS} answers held against the document" ;;
    esac
done
equal "the answers were held against the document" "$([ "${ANSWERS}" -ge 500 ] && echo yes || echo "${ANSWERS}")" yes
note "documented answers this try did not see:"
tr '\t' ' ' <<< "${NOTSEEN:-}" | sed 's/^/     - /'
if klog | grep -qi 'panicked\|a panic'; then fail "no panic in the log of the last start" "$(klog | grep -i -m 5 'panicked\|a panic' | redact)"; else pass "no panic in the log of the last start"; fi
finish
