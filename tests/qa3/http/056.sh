#!/usr/bin/env bash
# try: cookies of level 1 and of the browser over an ordinary stop of kage, over a kill, and session cookies of an idle jar
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
HOSTS=(try-a.test try-b.test try-c.test try-d.test)
cleanup() {
    local h
    for h in "${HOSTS[@]}"; do docker rm --force "qa3-${WORLD}-${h}" > /dev/null 2>&1; done
    rm -rf "${WORK}"
}
trap cleanup EXIT

# The site. No script and nothing to fetch in its pages: a cookie changes only
# where a path below says so. One line per request, with the Cookie header.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';

const keep = (c) => `${c}; Path=/; Max-Age=86400`;
const session = (c) => `${c}; Path=/`;
const gone = (name) => `${name}=; Path=/; Max-Age=0`;
const sets = {
  '/set1': [keep('bp_keep=1'), keep('bp_chg=v1'), keep('bp_del=1'), keep('sh_chg=v1'), keep('sh_del=1'),
    session('bs_keep=1'), session('bs_chg=v1')],
  '/set2': [keep('bp_chg=v2'), gone('bp_del')],
  '/set3': [keep('sh_chg=v2'), gone('sh_del'), session('bs_chg=v2'), keep('hp_new=1'), session('hs_new=1')],
  '/slow': [keep('slow=1'), session('slow_s=1')],
  '/last': [keep('last_p=1'), session('last_s=1')],
  '/blast': [keep('c_p=1'), session('c_s=1')],
  '/idle': [keep('idle_p=1'), session('idle_s=1')],
};
http.createServer((req, res) => {
  const path = req.url.split('?')[0];
  console.log('REQ ' + JSON.stringify({ path, cookie: req.headers.cookie ?? '' }));
  const answer = () => {
    const headers = { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' };
    if (sets[path]) headers['set-cookie'] = sets[path];
    res.writeHead(200, headers);
    res.end('<!doctype html><html><head><title>A page</title></head><body><h1>A page</h1>' +
      '<p>A page of the try, with some words to read on it, so that it is a page like any other one.</p></body></html>');
    console.log('ANS ' + JSON.stringify({ path, at: Date.now() }));
  };
  if (path === '/slow') setTimeout(answer, 8000);
  else answer();
}).listen(80, '0.0.0.0', () => console.log('listening'));
JS

up || exit 3
for h in "${HOSTS[@]}"; do serve "${h}" "${OUT}/site.mjs" || exit 3; done

# --- what the site, the jar and the sidecar say -----------------------------

reqs() { served "$1" | sed -n 's/^REQ //p' | jq --compact-output --slurp --arg p "$2" '[.[] | select(.path == $p)]'; }
was_asked() { [ "$(reqs "$1" "$2" | jq length)" -ge 1 ]; }
# set_of <words>: sorted, joined by one space. A cookie sent twice stays twice.
set_of() { printf '%s\n' "$@" | grep . | LC_ALL=C sort | paste -s -d ' ' -; }
# sent <host> <path>: the cookies of the last request there.
sent() {
    local _
    for _ in $(seq 1 20); do was_asked "$1" "$2" && break; sleep 0.5; done
    if ! was_asked "$1" "$2"; then echo "<no request>"; return; fi
    reqs "$1" "$2" | jq --raw-output '.[-1].cookie | split("; ")[]' | LC_ALL=C sort | paste -s -d ' ' -
}
# jar <host>: what the database holds for it, as name=value.
jar() {
    cli cookies list --domain "$1" --show-values --json 2> /dev/null |
        jq --raw-output '.cookies[] | "\(.name)=\(.value)"' | LC_ALL=C sort | paste -s -d ' ' -
}
changes() { sql "SELECT count(*) FROM http_cookie_changes" | tr -d ' \r'; }
# opens <opened|reused>: the Firefox sidecar's own count; "?" when it does not answer.
opens() {
    local text
    text="$(dc exec -T browser-firefox node -e "fetch('http://127.0.0.1:'+(process.env.SIDECAR_PORT||8090)+'/v1/metrics',{headers:{'x-kage-sidecar-token':process.env.SIDECAR_TOKEN}}).then(r=>r.text()).then(t=>console.log(t))" 2> /dev/null)"
    grep --quiet '^sidecar_contexts_open' <<< "${text}" || { echo "?"; return; }
    grep '^sidecar_context_opens_total{' <<< "${text}" | grep "result=\"$1\"" | awk '{ s += $NF } END { print s + 0 }'
}
# session <id> <host>: a session of a Firefox persona; leaves PERSONA.
session() {
    call POST /v1/sessions "{\"id\":\"$1\",\"persona\":{\"engines\":[\"firefox\"]},\"domain\":\"$2\"}"
    must expect 201 "a session of a Firefox persona for $2"
    PERSONA="$(value '.persona.id // empty')"
}
# ask <session> <persona> <level> <url> <what>
ask() {
    fetch "$4" "$3" "\"session_id\":\"$1\",\"max_retries\":0,\"timeout_ms\":60000"
    check "$5: ok at level $3, by the session's persona" \
        "${STATUS} == 200 and .outcome == \"ok\" and .level == $3 and .persona.id == \"$2\""
}
start_kage() {
    svc start kage > /dev/null 2>&1 || { _bench "kage did not start"; finish; }
    must ready 180
}

# prepare <session> <persona> <host>: both sides set, change and delete; at
# the end level 1 has made changes that the browser has not been given yet.
FIRST="$(set_of bp_keep=1 bp_chg=v1 bp_del=1 sh_chg=v1 sh_del=1 bs_keep=1 bs_chg=v1)"
SECOND="$(set_of bp_keep=1 bp_chg=v2 sh_chg=v1 sh_del=1 bs_keep=1 bs_chg=v1)"
FULL=(bp_keep=1 bp_chg=v2 sh_chg=v2 bs_keep=1 bs_chg=v2 hp_new=1 hs_new=1)
prepare() {
    local s="$1" p="$2" h="$3" before
    ask "$s" "$p" 2 "http://$h/set1" "$h: the browser gets seven cookies"
    ask "$s" "$p" 1 "http://$h/r/seed" "$h: level 1 reads"
    equal "$h, control: level 1 sends what the browser set" "$(sent "$h" /r/seed)" "${FIRST}"
    ask "$s" "$p" 2 "http://$h/set2" "$h: the browser changes one and loses one"
    ask "$s" "$p" 1 "http://$h/r/two" "$h: level 1 reads again"
    equal "$h, control: level 1 has the browser's change and deletion" "$(sent "$h" /r/two)" "${SECOND}"
    before="$(changes)"
    ask "$s" "$p" 1 "http://$h/set3" "$h: level 1 changes, deletes and adds"
    ask "$s" "$p" 1 "http://$h/r/three" "$h: level 1 reads its own changes"
    equal "$h, control: level 1 has its changes before the restart" "$(sent "$h" /r/three)" "$(set_of "${FULL[@]}")"
    equal "$h, control: the changes of level 1 wait for the browser (${before} rows before them)" \
        "$([ "$(changes)" -gt "${before}" ] && echo waiting || echo none)" waiting
}

# --- 1: an ordinary stop, with a level-1 fetch on its way -------------------

echo "==> 1. set, change, stop kage in the ordinary way, start it"
session stop1 try-a.test
PA="${PERSONA}"
prepare stop1 "${PA}" try-a.test

(
    fetch http://try-a.test/slow 1 '"session_id":"stop1","max_retries":0,"timeout_ms":60000'
    echo "${STATUS} $(value .outcome)" > "${WORK}/slow"
) &
must until_true 30 "the slow page is on its way" was_asked try-a.test /slow
stopped_at="$(date +%s%3N)"
svc stop kage > /dev/null 2>&1
wait
answered_at="$(served try-a.test | sed -n 's/^ANS //p' | jq --slurp '[.[] | select(.path == "/slow")][-1].at // 0')"
if [ "${answered_at}" -gt "${stopped_at}" ]; then
    pass "control: the stop began $((answered_at - stopped_at)) ms before the site answered"
else
    not_met "the fetch was on its way when the stop began"
fi
equal "control: kage ended in the ordinary way" "$(exit_code kage)" 0
equal "the fetch on its way at the stop is answered" "$(cat "${WORK}/slow" 2> /dev/null)" "200 ok"
equal "control: the Firefox sidecar went on" "$(restarts browser-firefox) $(healthy browser-firefox && echo healthy)" "0 healthy"
start_kage

AFTER=("${FULL[@]}" slow=1 slow_s=1)
equal "stop: the jar holds everything, the last fetch's cookies too, nothing twice" "$(jar try-a.test)" "$(set_of "${AFTER[@]}")"
ask stop1 "${PA}" 1 http://try-a.test/r/l1 "stop: level 1 after the start"
equal "stop: level 1 sends every cookie once, newest values, nothing deleted" "$(sent try-a.test /r/l1)" "$(set_of "${AFTER[@]}")"
opened="$(opens opened)"
ask stop1 "${PA}" 2 http://try-a.test/r/br "stop: the browser after the start"
equal "control: the browser's context had been closed by the stop, and is opened anew (opened was ${opened})" \
    "$([ "${opened}" != '?' ] && [ "$(opens opened)" -gt "${opened}" ] && echo anew || echo "no ($(opens opened))")" anew
BR="$(sent try-a.test /r/br)"
note "the browser sent: ${BR}"
# bs_keep and bs_chg are session cookies the browser had when it was closed: it
# may have lost them, and then neither comes back; where it kept them, the one
# level 1 changed has the new value. Both or neither, then.
lost="$(tr ' ' '\n' <<< "${BR}" | grep -x -F -e bs_keep=1 -e bs_chg=v1 -e bs_chg=v2 | LC_ALL=C sort | paste -s -d ' ' -)"
case "${lost}" in
'') pass "stop: the browser lost its session cookies with the context, and none was brought back" ;;
'bs_chg=v2 bs_keep=1') pass "stop: the browser kept its session cookies, and has level 1's new value" ;;
*) fail "stop: the browser's session cookies are both gone, or both there with the newest value" "got: ${lost}" ;;
esac
rest="$(tr ' ' '\n' <<< "${BR}" | grep -v '^bs_' | LC_ALL=C sort | paste -s -d ' ' -)"
equal "stop: the browser has the persistent ones and level 1's new ones, no old and no deleted one" \
    "${rest}" "$(set_of bp_keep=1 bp_chg=v2 sh_chg=v2 hp_new=1 hs_new=1 slow=1 slow_s=1)"
equal "stop: the browser sends no name twice" "$(tr ' ' '\n' <<< "${BR}" | cut -d= -f1 | uniq -d | paste -s -d ' ' -)" ""
ask stop1 "${PA}" 1 http://try-a.test/r/l2 "stop: level 1 after the browser"
equal "stop: level 1 sends what the browser holds, no more and no less" "$(sent try-a.test /r/l2)" "${BR}"
CALL_LIMIT=15 call DELETE /v1/sessions/stop1

# --- 2: killed right after a level-1 answer ---------------------------------

echo "==> 2. the same, kage killed right after a level-1 answer"
session kill1 try-b.test
PB="${PERSONA}"
prepare kill1 "${PB}" try-b.test
ask kill1 "${PB}" 1 http://try-b.test/last "kill: the last fetch before the kill"
svc kill kage > /dev/null 2>&1
equal "control: kage was killed" "$(exit_code kage)" 137
equal "control: the Firefox sidecar went on" "$(restarts browser-firefox) $(healthy browser-firefox && echo healthy)" "0 healthy"
start_kage

AFTER=("${FULL[@]}" last_p=1 last_s=1)
equal "kill: the jar holds everything, the last fetch's cookies too, nothing twice" "$(jar try-b.test)" "$(set_of "${AFTER[@]}")"
ask kill1 "${PB}" 1 http://try-b.test/r/l1 "kill: level 1 after the start"
equal "kill: level 1 sends every cookie once, newest values, nothing deleted" "$(sent try-b.test /r/l1)" "$(set_of "${AFTER[@]}")"
opened="$(opens opened)"
reused="$(opens reused)"
ask kill1 "${PB}" 2 http://try-b.test/r/br "kill: the browser after the start"
equal "control: the browser's context outlived the kill and is taken up (opened ${opened}, reused ${reused} before)" \
    "$([ "${opened}" != '?' ] && [ "$(opens opened)" = "${opened}" ] && [ "$(opens reused)" -gt "${reused}" ] && echo taken-up || echo "no (opened $(opens opened), reused $(opens reused))")" taken-up
equal "kill: the browser has all of them, its session cookies too, and level 1's changes" \
    "$(sent try-b.test /r/br)" "$(set_of "${AFTER[@]}")"
ask kill1 "${PB}" 1 http://try-b.test/r/l2 "kill: level 1 after the browser"
equal "kill: level 1 still sends the same" "$(sent try-b.test /r/l2)" "$(set_of "${AFTER[@]}")"
CALL_LIMIT=15 call DELETE /v1/sessions/kill1

# --- 3: killed right after a browser's answer -------------------------------

echo "==> 3. kage killed right after a browser's answer set cookies"
session kill2 try-c.test
PC="${PERSONA}"
ask kill2 "${PC}" 2 http://try-c.test/blast "kill after a browser page: the page that sets two cookies"
svc kill kage > /dev/null 2>&1
equal "control: kage was killed" "$(exit_code kage)" 137
start_kage
equal "kill after a browser page: the jar has the browser's two cookies" "$(jar try-c.test)" "$(set_of c_p=1 c_s=1)"
ask kill2 "${PC}" 1 http://try-c.test/r/l1 "kill after a browser page: level 1 first"
equal "kill after a browser page: level 1 sends them" "$(sent try-c.test /r/l1)" "$(set_of c_p=1 c_s=1)"
ask kill2 "${PC}" 2 http://try-c.test/r/br "kill after a browser page: the browser"
equal "kill after a browser page: the browser still sends them" "$(sent try-c.test /r/br)" "$(set_of c_p=1 c_s=1)"
CALL_LIMIT=15 call DELETE /v1/sessions/kill2

# --- 4: a jar that sat idle longer than http.session_cookie_idle -------------

echo "==> 4. kage down for longer than session_cookie_idle (set to 40 s, shipped 12 h)"
session idle1 try-d.test
PD="${PERSONA}"
ask idle1 "${PD}" 1 http://try-d.test/idle "idle: level 1 gets a persistent and a session cookie"
ask idle1 "${PD}" 1 http://try-d.test/r/before "idle: level 1 reads"
equal "idle, control: both cookies are there before the stop" "$(sent try-d.test /r/before)" "$(set_of idle_p=1 idle_s=1)"
svc stop kage > /dev/null 2>&1
down_since="${SECONDS}"
setting KAGE__HTTP__SESSION_COOKIE_IDLE=40s
while [ $((SECONDS - down_since)) -lt 50 ]; do sleep 2; done
recreate kage > /dev/null 2>&1 || { _bench "kage did not start with the setting"; finish; }
must ready 180
equal "idle, control: kage runs with the setting" \
    "$(docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$(_container kage)" | grep -x 'KAGE__HTTP__SESSION_COOKIE_IDLE=40s')" \
    'KAGE__HTTP__SESSION_COOKIE_IDLE=40s'
ask idle1 "${PD}" 1 http://try-d.test/r/l1 "idle: level 1 after 50 s down"
equal "idle: level 1 keeps the persistent cookie and drops the session cookie" "$(sent try-d.test /r/l1)" idle_p=1
equal "idle: the jar no longer holds the session cookie" "$(jar try-d.test)" idle_p=1
ask idle1 "${PD}" 2 http://try-d.test/r/br "idle: the browser"
equal "idle: the browser gets level 1's persistent cookie, not the dropped one" "$(sent try-d.test /r/br)" idle_p=1
ask idle1 "${PD}" 1 http://try-d.test/r/l2 "idle: level 1 after the browser"
equal "idle: the dropped cookie does not come back" "$(sent try-d.test /r/l2)" idle_p=1

finish
