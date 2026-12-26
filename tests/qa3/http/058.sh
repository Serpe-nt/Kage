#!/usr/bin/env bash
# try: five level-1 fetches of one session at once, then with one cut by its timeout: what the jar, the database and the next request hold
# limit: 15m
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
cleanup() {
    docker rm --force "qa3-${WORLD}-try-a.test" > /dev/null 2>&1
    rm -rf "${WORK}"
}
trap cleanup EXIT

# One random word per cookie value. The site's log and every line printed here
# have the word's name in its place.
#   o<id>  the own cookie of fetch <id>      s<id>  what that fetch gives `shared`
declare -A W
WORDS=()
word() { W[$1]="w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"; WORDS+=("$1=${W[$1]}"); }
word keep; word s0; word hop
for round in 1 2 3 4; do for n in 1 2 3 4 5; do word "o${round}${n}"; word "s${round}${n}"; done; done
word o35t
scrub() { local text="$1" name; for name in "${!W[@]}"; do text="${text//${W[${name}]}/<${name}>}"; done; printf '%s' "${text}"; }

up || exit 3

# --- the site -----------------------------------------------------------------
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
const w = Object.fromEntries(process.argv.slice(2).map((p) => p.split('=')));
const scrub = (text) => Object.entries(w).reduce((t, [name, word]) => t.split(word).join(`<${name}>`), text);
const say = (event) => console.log('LOG ' + JSON.stringify(event));
const cookie = (name, key) => `${name}=${w[key]}; Path=/; Max-Age=3600`;
const page = '<html><head><title>A page</title></head><body><h1>A page</h1><p>A page of the try, with some words to read on it.</p></body></html>';
const head = { 'content-type': 'text/html; charset=utf-8' };
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://try-a.test');
    const path = url.pathname;
    const id = url.searchParams.get('id') ?? '';
    const delay = Number(url.searchParams.get('d') ?? 0);
    say({ ev: 'req', at: Date.now(), path, id, cookie: scrub(req.headers.cookie ?? '') });
    let timer;
    res.on('finish', () => say({ ev: 'sent', at: Date.now(), path, id }));
    res.on('close', () => {
      clearTimeout(timer);
      clearInterval(timer);
      if (!res.writableFinished) say({ ev: 'closed', at: Date.now(), path, id });
    });
    const answer = (cookies) => {
      res.writeHead(200, cookies.length ? { ...head, 'set-cookie': cookies } : head);
      res.end(page);
    };
    if (path === '/seed') return answer([cookie('keep', 'keep'), cookie('shared', 's0')]);
    if (path === '/probe') return answer([]);
    if (path === '/one') {
      timer = setTimeout(() => answer([cookie(`o${id}`, `o${id}`), cookie('shared', `s${id}`)]), delay);
      return;
    }
    // Nothing at all until long after the fetch gave up.
    if (path === '/silent') {
      timer = setTimeout(() => answer([cookie(`o${id}`, `o${id}`)]), 100000);
      return;
    }
    // A redirect answer with a cookie, and a target that says nothing.
    if (path === '/hop') {
      res.writeHead(302, { location: `/silent?id=${id}t`, 'set-cookie': cookie('hop', 'hop') });
      return res.end();
    }
    // The head with a cookie and a part of the body at once, the rest a byte a second.
    if (path === '/body') {
      res.writeHead(200, { ...head, 'set-cookie': cookie(`o${id}`, `o${id}`), 'content-length': '4000' });
      res.write(page);
      timer = setInterval(() => res.write('.'), 1000);
      return;
    }
    res.writeHead(404, head).end('not here');
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" "${WORDS[@]}" || exit 3
site_log() { served try-a.test | sed -n 's/^LOG //p' | jq --compact-output --slurp .; }
# events <ev> <path> <id>: how many such lines the site has.
events() { site_log | jq --arg e "$1" --arg p "$2" --arg i "$3" '[.[] | select(.ev == $e and .path == $p and .id == $i)] | length'; }
reaches() { get http://try-a.test/ping; }
must until_true 30 "the site answers in the world" reaches

# --- what is held where -------------------------------------------------------
# EXPECT: name of a cookie -> name of the word it must have.
declare -A EXPECT
lines() { LC_ALL=C sort | tr '\n' ' ' | sed 's/ *$//'; }
expected() { local name; for name in "${!EXPECT[@]}"; do echo "${name}=<${EXPECT[${name}]}>"; done | lines; }
db() { scrub "$(sql "SELECT name, value FROM http_cookies WHERE domain = 'try-a.test'")" | grep '|' | tr -d ' \r' | sed 's/|/=/' | lines; }
jar_json() { cli cookies list --domain try-a.test --show-values --json; }
jar() { scrub "$(jar_json)" | jq --raw-output '.cookies[] | "\(.name)=\(.value)"' | lines; }
db_settles() {
    local end=$((SECONDS + 15))
    while [ "$(db)" != "$(expected)" ] && [ "${SECONDS}" -lt "${end}" ]; do sleep 1; done
}
# next_sends <what>: one more fetch of the session; what the site got with it.
next_sends() {
    local before sent
    before="$(events req /probe "")"
    CALL_LIMIT=90 fetch http://try-a.test/probe 1 '"session_id":"try058","max_retries":0'
    equal "$1: the next request is answered ok" "${STATUS} $(value .outcome) $(value .persona.id)" "200 ok ${PERSONA}"
    equal "$1: control, the site was asked once more" "$(events req /probe "")" "$((before + 1))"
    sent="$(site_log | jq --raw-output '[.[] | select(.ev == "req" and .path == "/probe")] | last | .cookie')"
    SENT="$(sed 's/; /\n/g' <<< "${sent}" | sed '/^$/d' | lines)"
}

# side <id> <path and query> [more members]: a fetch of the session, in the
# background; its answer goes to files.
side() {
    (
        CALL_LIMIT=150 fetch "http://try-a.test$2" 1 "\"session_id\":\"try058\",\"max_retries\":0,\"include\":[\"headers\"]${3:+,$3}"
        printf '%s' "${STATUS}" > "${WORK}/$1.status"
        printf '%s' "${BODY}" > "${WORK}/$1.body"
    ) &
}
answer() { cat "${WORK}/$1.body"; }
said() { echo "$(cat "${WORK}/$1.status") $(answer "$1" | jq --raw-output '"\(.outcome) \(.level) \(.persona.id)"' 2> /dev/null)"; }
# clean <what> <ids>: no answer holds a cookie value, and each shows its
# Set-Cookie lines redacted (the control that there was something to hide).
clean() {
    local what="$1" id name text found="" shown=""
    shift
    for id in "$@"; do
        text="$(scrub "$(answer "${id}")")"
        for name in "${!W[@]}"; do [[ "${text}" == *"<${name}>"* ]] && found="${found}${id}:${name} "; done
        jq --exit-status --arg c "o${id}=[redacted]" '[.headers[]? | select((.name | ascii_downcase) == "set-cookie") | .value | select(startswith($c))] | length == 1' \
            <<< "$(answer "${id}")" > /dev/null 2>&1 || shown="${shown}${id} "
    done
    equal "${what}: no answer holds a cookie's value" "${found}" ""
    equal "${what}: each answer shows its own Set-Cookie, redacted" "${shown}" ""
}
# last_of <round>: the id of the /one answer the site sent last in that round.
last_of() { site_log | jq --raw-output --arg r "$1" '[.[] | select(.ev == "sent" and .path == "/one" and (.id | startswith($r)))] | last | .id'; }
# succeeded <what> <ids...>: checks of the fetches that must be answered; their
# own cookies are expected from here on.
succeeded() {
    local what="$1" id
    shift
    for id in "$@"; do
        equal "${what}, fetch ${id}: answered ok at level 1 by the session's persona" "$(said "${id}")" "200 ok 1 ${PERSONA}"
        equal "${what}, fetch ${id}: the site was asked for it once" "$(events req /one "${id}")" 1
        EXPECT[o${id}]="o${id}"
    done
}

# --- the session, and two cookies that are there before -------------------------
call POST /v1/sessions '{"id":"try058","domain":"try-a.test","persona":{"engines":["firefox"]}}'
must expect 201 "a session with a Firefox persona"
PERSONA="$(value .persona.id)"
CALL_LIMIT=90 fetch http://try-a.test/seed 1 '"session_id":"try058","max_retries":0'
must equal "the seed: answered ok" "${STATUS} $(value .outcome) $(value .persona.id)" "200 ok ${PERSONA}"
EXPECT[keep]=keep
EXPECT[shared]=s0
db_settles
must equal "control: the database has the two cookies before the fetches" "$(db)" "$(expected)"

echo "==> 1. five fetches at once, some slow"
delays=(4000 500 2500 1000 1800)
for n in 1 2 3 4 5; do side "1${n}" "/one?id=1${n}&d=${delays[n - 1]}"; done
wait
succeeded "round 1" 11 12 13 14 15
clean "round 1" 11 12 13 14 15
last="$(last_of 1)"
note "the answer the site sent last: fetch ${last}"
EXPECT[shared]="s${last}"
db_settles
equal "round 1: the database holds every cookie, shared with the last answer's value" "$(db)" "$(expected)"
equal "round 1: kage cookies list holds the same" "$(jar)" "$(expected)"
equal "round 1: they are one persona's jar behind one proxy" "$(jar_json | jq --raw-output '[.cookies[] | "\(.proxy) \(.persona)"] | unique | length')" 1
next_sends "round 1"
equal "round 1: the next request sends them all, each once" "${SENT}" "$(expected)"

echo "==> 1b. the same after a restart of Kage: the jar comes from the database"
svc restart kage > /dev/null 2>&1 || { _bench "kage did not restart"; exit 3; }
must ready 180 3
next_sends "after the restart"
equal "after the restart: the next request sends them all" "${SENT}" "$(expected)"

# round_of_four <round> <cut id> <cut path>: four that answer and one that is
# cut by its timeout of 6 s, all at once.
round_of_four() {
    local round="$1" cut="$2" path="$3" n
    local wait_ms=(2500 500 1500 1000)
    side "${cut}" "${path}" '"timeout_ms":6000'
    for n in 1 2 3 4; do side "${round}${n}" "/one?id=${round}${n}&d=${wait_ms[n - 1]}"; done
    wait
    succeeded "round ${round}" "${round}1" "${round}2" "${round}3" "${round}4"
    clean "round ${round}" "${round}1" "${round}2" "${round}3" "${round}4"
    equal "round ${round}: the cut fetch ${cut} is answered as timed out" "$(cat "${WORK}/${cut}.status") $(answer "${cut}" | jq --raw-output .outcome 2> /dev/null)" "200 timeout"
    [ "${HELD}" = true ] || note "$(scrub "$(answer "${cut}")" | head -c 800)"
    last="$(last_of "${round}")"
    note "the answer the site sent last: fetch ${last}"
    EXPECT[shared]="s${last}"
}

echo "==> 2. one of five is cut before the site says anything"
round_of_four 2 25 "/silent?id=25"
equal "round 2: control, the cut fetch reached the site" "$(events req /silent 25)" 1
equal "round 2: control, the site had not answered it" "$(events sent /silent 25)" 0
db_settles
equal "round 2: the database holds the four new ones, the old ones and none of the cut one" "$(db)" "$(expected)"
next_sends "round 2"
equal "round 2: the next request sends the same" "${SENT}" "$(expected)"

echo "==> 3. one of five is cut after a redirect answer that set a cookie"
round_of_four 3 35 "/hop?id=35"
equal "round 3: control, the redirect was sent" "$(events sent /hop 35)" 1
equal "round 3: control, the target was asked and had not answered" "$(events req /silent 35t) $(events sent /silent 35t)" "1 0"
equal "round 3: control, the target's request carried the redirect's cookie" "$(site_log | jq '[.[] | select(.ev == "req" and .path == "/silent" and .id == "35t") | .cookie | contains("hop=<hop>")] | any')" true
EXPECT[hop]=hop
db_settles
equal "round 3: the database holds the redirect's cookie beside the others" "$(db)" "$(expected)"
next_sends "round 3"
equal "round 3: the next request sends the same" "${SENT}" "$(expected)"

echo "==> 4. one of five is cut in the middle of its body, after its head set a cookie"
# The documents do not say whether that cookie is kept: it is noted, and only
# the database and the next request have to agree.
round_of_four 4 45 "/body?id=45"
equal "round 4: control, the site sent the head and had not finished" "$(events req /body 45) $(events sent /body 45)" "1 0"
sleep 3 # a save that is under way; there is no state to ask for when the cookie is not kept
# Round 3 has judged the redirect's cookie: here it is taken as it is.
grep -q 'hop=' <<< "$(db)" || unset 'EXPECT[hop]'
if grep -q 'o45=' <<< "$(db)"; then
    note "round 4: the cookie of the cut answer's head is in the database"
    EXPECT[o45]=o45
else
    note "round 4: the cookie of the cut answer's head is not in the database"
fi
db_settles
equal "round 4: the database holds the cookies of the four beside the old ones" "$(db)" "$(expected)"
next_sends "round 4"
equal "round 4: the next request sends what the database holds" "${SENT}" "$(db)"

echo "==> what each request carried, and what is in the logs"
note "most fetches the site had open at once in round 1: $(site_log | jq 'reduce (.[] | select(.path == "/one" and (.id | startswith("1")))) as $e ([0, 0]; .[0] += (if $e.ev == "req" then 1 else -1 end) | .[1] = ([.[1], .[0]] | max)) | .[1]')"
# A request that came 100 ms or more after an answer had gone out carries its cookie.
carried="$(site_log | jq --compact-output '. as $all | [ $all[] | select(.ev == "req" and .path == "/one") as $r
    | $all[] | select(.ev == "sent" and .path == "/one" and .at <= ($r.at - 100)) | .id as $a
    | {request: ($r.id), answer: $a, held: ($r.cookie | split("; ") | index("o\($a)=<o\($a)>") != null)} ]')"
if [ "$(jq length <<< "${carried}")" -eq 0 ]; then
    skip "no fetch came after another's answer, so none had a cookie of another to carry"
else
    equal "every request carried the cookies of the answers that had gone out before it ($(jq length <<< "${carried}") pairs)" \
        "$(jq --raw-output '[.[] | select(.held | not) | "\(.request) lacks o\(.answer)"] | join(", ")' <<< "${carried}")" ""
fi
for service in kage browser-firefox browser-chromium; do
    text="$(klog "${service}")"
    found=""
    for name in "${!W[@]}"; do [[ "${text}" == *"${W[${name}]}"* ]] && found="${found}${name} "; done
    [ "${service}" != kage ] || equal "control: Kage's log has lines" "$([ "$(grep -c . <<< "${text}")" -ge 5 ] && echo yes)" yes
    equal "no cookie value in the log of ${service}" "${found}" ""
done
site_log > "${OUT}/site.json"
finish
