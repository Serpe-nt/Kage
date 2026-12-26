#!/usr/bin/env bash
# try: kage cookies list and clear on a running stack: three jars, filters, refusal beside the server, clears while stopped, what the sites get after each start
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

WORK="$(mktemp --directory)"
: > "${WORK}/stderr.all"
cleanup() {
    docker rm --force "qa3-${WORLD}-try-a.test" > /dev/null 2>&1
    rm -rf "${WORK}"
}
trap cleanup EXIT

# One random word per persona and cookie, and per persona and asset ETag.
# Printed only as <who.name>.
WHOS=(de at ch)
declare -A COUNTRY=([de]=DE [at]=AT [ch]=CH)
declare -A W
for who in "${WHOS[@]}"; do
    for name in sid dom sub xx oth a_css a_js s_css x_css b_css; do
        W[${who}.${name}]="w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"
    done
done
WORDS="$(for k in "${!W[@]}"; do echo "${k} ${W[$k]}"; done | jq --raw-input --compact-output --null-input '[inputs | split(" ") | {(.[0]): .[1]}] | add')"
scrub() { local text="$1" k; for k in "${!W[@]}"; do text="${text//${W[$k]}/<${k}>}"; done; printf '%s' "${text}"; }
# leaks <text>: the names of the words that are in it.
leaks() { local k; for k in "${!W[@]}"; do [[ "$1" == *"${W[$k]}"* ]] && printf '%s ' "${k}"; done; return 0; }
# clean <what> <text>: the text is not empty and holds none of the words.
clean() {
    if [ -z "$2" ]; then fail "$1" "there was no text to look into"; else equal "$1" "$(leaks "$2")" ""; fi
}

# --- the world: three Firefox personas, one per country; assets on ------------
ALLOW="$(sed -n 's/.*--pass, e2e-only-a, --allow, "\([^"]*\)".*/\1/p' "${QA3}/world.yaml")"
[ -n "${ALLOW}" ] || { echo "BROKEN world.yaml has no allow list"; exit 3; }
ALLOW="${ALLOW},sub.try-a.test:80,xtry-a.test:80"
{
    echo "services:"
    for p in a b c; do
        echo "  proxy-${p}:"
        echo "    command: [/qa/proxy.mjs, --port, \"3128\", --user, provider-${p}, --pass, e2e-only-${p}, --allow, \"${ALLOW}\"]"
    done
} > "${WORK}/overlay.yaml"
LIST=$'proxy-a:3128:provider-a:e2e-only-a:DE\nproxy-b:3128:provider-b:e2e-only-b:AT\nproxy-c:3128:provider-c:e2e-only-c:CH'
up "--overlay=${WORK}/overlay.yaml" KAGE__HTTP__FETCH_SUBRESOURCES=true "KAGE__PROXIES__STATIC_LIST=${LIST}" \
    'KAGE__PERSONAS__MIX=[{engine="firefox",os="windows",weight=60},{engine="firefox",os="macos",weight=40}]' || exit 3

# --- the sites: one server under four names ----------------------------------
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
const words = JSON.parse(process.argv[2]);
const scrub = (t) => Object.entries(words).reduce((s, [k, w]) => s.split(w).join(`<${k}>`), t);
const sites = {
  'try-a.test': { cookies: [['sid', ''], ['dom', '; Domain=try-a.test']], assets: ['a.css', 'a.js'] },
  'sub.try-a.test': { cookies: [['sub', '']], assets: ['s.css'] },
  'xtry-a.test': { cookies: [['xx', '']], assets: ['x.css'] },
  'try-b.test': { cookies: [['oth', '']], assets: ['b.css'] },
};
http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://site.invalid');
    const host = (req.headers.host ?? '').replace(/:\d+$/, '');
    const who = url.searchParams.get('who');
    const path = url.pathname;
    console.log('REQ ' + scrub(JSON.stringify({ host, path, who, cookie: req.headers.cookie, inm: req.headers['if-none-match'] })));
    const site = sites[host];
    if (site && path === '/page') {
      const headers = { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' };
      if (url.searchParams.get('set') === '1') {
        headers['set-cookie'] = site.cookies.map(([name, more]) => `${name}=${words[`${who}.${name}`]}; Path=/; Max-Age=3600${more}`);
      }
      const links = site.assets.map((a) =>
        a.endsWith('.css') ? `<link rel="stylesheet" href="/${a}?who=${who}">` : `<script src="/${a}?who=${who}"></script>`,
      );
      res.writeHead(200, headers);
      return res.end(
        `<!doctype html><html><head><title>A page</title>${links.join('')}</head><body><h1>A page</h1><p>A page of the try, with some words to read on it.</p></body></html>`,
      );
    }
    if (site && site.assets.includes(path.slice(1))) {
      const etag = `"${words[`${who}.${path.slice(1).replace('.', '_')}`]}"`;
      const headers = { etag, 'cache-control': 'no-cache' };
      if (req.headers['if-none-match'] === etag) {
        res.writeHead(304, headers);
        return res.end();
      }
      res.writeHead(200, { ...headers, 'content-type': path.endsWith('.css') ? 'text/css' : 'text/javascript' });
      return res.end('/* a few bytes */');
    }
    res.writeHead(404, { 'content-type': 'text/plain' });
    res.end('no');
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" "${WORDS}" || exit 3
NET="qa-${WORLD}_default"
docker network disconnect "${NET}" "qa3-${WORLD}-try-a.test" > /dev/null &&
    docker network connect --alias try-a.test --alias sub.try-a.test --alias xtry-a.test --alias try-b.test \
        "${NET}" "qa3-${WORLD}-try-a.test" > /dev/null || { _bench "the site got no further names"; exit 3; }
HOSTS=(try-a.test sub.try-a.test xtry-a.test try-b.test)
all_names() { local h; for h in "${HOSTS[@]}"; do get "http://${h}/ping" || return 1; done; }
must until_true 30 "all four names answer in the world" all_names

hits() { served try-a.test | sed -n 's/^REQ //p' | jq --compact-output --slurp '.'; }

# --- the personas, their proxies, sessions -----------------------------------
PERSONAS="$(cli persona list --json)"
declare -A PROXY PERSONA
for who in "${WHOS[@]}"; do
    PROXY[${who}]="$(jq --raw-output --arg c "${COUNTRY[$who]}" '[.personas[] | select(.country == $c and .state != "retired")] | first | .proxy_id // empty' <<< "${PERSONAS}")"
    PERSONA[${who}]="$(jq --raw-output --arg c "${COUNTRY[$who]}" '[.personas[] | select(.country == $c and .state != "retired")] | first | .id // empty' <<< "${PERSONAS}")"
    must equal "control: there is a persona and a proxy of ${COUNTRY[$who]}" "$([ -n "${PROXY[$who]}" ] && [ -n "${PERSONA[$who]}" ] && echo yes)" yes
done

ROUND=0
_session() {
    call POST /v1/sessions "{\"id\":\"s-$1-${ROUND}\",\"persona\":{\"countries\":[\"${COUNTRY[$1]}\"],\"engines\":[\"firefox\"]}}"
    [ "${STATUS}" = 201 ]
}
sessions() {
    local who
    ROUND=$((ROUND + 1))
    for who in "${WHOS[@]}"; do
        must until_true 60 "a session of the ${COUNTRY[$who]} persona (round ${ROUND})" _session "${who}"
        must equal "control: that session's persona is in ${COUNTRY[$who]}" "$(value .persona.country)" "${COUNTRY[$who]}"
    done
}
end_sessions() { local who; for who in "${WHOS[@]}"; do call DELETE "/v1/sessions/s-${who}-${ROUND}"; done; }

# visit_all <set 0|1>: every persona reads the page of every name at level 1.
# Leaves H, the requests that reached the sites meanwhile.
visit_all() {
    local from who host bad=""
    from="$(hits | jq length)"
    for who in "${WHOS[@]}"; do
        for host in "${HOSTS[@]}"; do
            fetch "http://${host}/page?who=${who}&set=$1" 1 "\"session_id\":\"s-${who}-${ROUND}\",\"max_retries\":0"
            [ "${STATUS} $(value .outcome) $(value .level)" = "200 ok 1" ] || bad="${bad}${who} ${host}: HTTP ${STATUS} $(value '.outcome // .code'); "
        done
    done
    must equal "control: all 12 fetches answered ok at level 1 (round ${ROUND})" "${bad}" ""
    sleep 1
    H="$(hits | jq --compact-output ".[${from}:]")"
}

# state <who>: per name, the cookies the page request brought, and per asset
# whether it was asked with that persona's ETag (kept), with none (forgot).
state() {
    jq --raw-output --arg who "$1" '
        . as $all
        | def last_of($h; $p): [$all[] | select(.who == $who and .host == $h and .path == $p)] | last;
        [["try-a.test", ["a.css", "a.js"]], ["sub.try-a.test", ["s.css"]], ["xtry-a.test", ["x.css"]], ["try-b.test", ["b.css"]]][]
        | .[0] as $h | .[1] as $assets
        | (last_of($h; "/page")
            | if . == null then "unasked"
              elif (.cookie // "") == "" then "none"
              else .cookie | split("; ") | map(split("=") as $p | if $p[1] == "<\($who).\($p[0])>" then $p[0] else $p[0] + "(wrong)" end) | sort | join(",")
              end) as $cookies
        | [$assets[] as $a | last_of($h; "/" + $a)
            | if . == null then "\($a)=unasked"
              elif .inm == null then "\($a)=forgot"
              elif .inm == "\"<\($who).\($a | sub("\\."; "_"))>\"" then "\($a)=kept"
              else "\($a)=other" end] as $got
        | "\($h): \($cookies) | \($got | join(" "))"' <<< "${H}"
}
# want <cookies kept|forgot> x4, in the order try-a, sub, xtry-a, try-b.
want() {
    echo "try-a.test: $1 | a.css=$2 a.js=$2"
    echo "sub.try-a.test: $3 | s.css=$4"
    echo "xtry-a.test: $5 | x.css=$6"
    echo "try-b.test: $7 | b.css=$8"
}

# --- what the store holds -------------------------------------------------
# listed [filters]: "who domain name" per cookie, sorted, of `list --json`.
listed() {
    cli cookies list --json "$@" 2>> "${WORK}/stderr.all" | jq --raw-output \
        --arg de "${PROXY[de]}" --arg at "${PROXY[at]}" --arg ch "${PROXY[ch]}" \
        '{($de): "de", ($at): "at", ($ch): "ch"} as $m | .cookies[] | "\($m[.proxy] // "?") \(.domain) \(.name)"' | LC_ALL=C sort
}
# rows <who:domain/name ...>
rows() { local x; for x in "$@"; do x="${x/:/ }"; echo "${x/\// }"; done | LC_ALL=C sort; }
full_jar() { local who; for who in "$@"; do rows "${who}:try-a.test/sid" "${who}:try-a.test/dom" "${who}:sub.try-a.test/sub" "${who}:xtry-a.test/xx" "${who}:try-b.test/oth"; done | LC_ALL=C sort; }
assets_held() { sql "SELECT p.country, a.host, count(*) FROM http_assets a JOIN personas p ON p.id = a.persona_id GROUP BY 1, 2" | LC_ALL=C sort; }
# assets_of <CC> <host=count ...>
assets_of() { local c="$1" x; shift; for x in "$@"; do echo "${c}|${x%=*}|${x#*=}"; done; }
all_assets() { assets_of "$1" try-a.test=2 sub.try-a.test=1 xtry-a.test=1 try-b.test=1; }
events() { sql "SELECT count(*) FROM audit_events WHERE action = '$1'"; }

# --- the command, beside the server (exec) and with it stopped (run) ---------
# on <args> / off <args>: leaves C_OUT, C_ERR, C_RC.
on() { C_OUT="$(dc exec -T kage /usr/local/bin/kage cookies "$@" 2> "${WORK}/err")"; C_RC=$?; _err; }
off() { C_OUT="$(dc run --rm --no-deps -T kage cookies "$@" 2> "${WORK}/err")"; C_RC=$?; _err; }
_err() { C_ERR="$(cat "${WORK}/err")"; cat "${WORK}/err" >> "${WORK}/stderr.all"; }
said() { if grep --quiet --fixed-strings "$1" <<< "${C_ERR}"; then echo 1; else echo 0; fi; }

stop_kage() {
    end_sessions
    svc stop kage > /dev/null 2>&1
    must equal "control: the server is stopped" "$(docker inspect --format '{{.State.Running}}' "$(_container kage)")" false
}
start_kage() {
    svc start kage > /dev/null 2>&1
    must ready 180
    sessions
}

# =============================================================================
echo "==> 1. every persona gets cookies and assets at four names"
sessions
visit_all 1
FULL="$(full_jar "${WHOS[@]}")"
ASSETS="$({ all_assets DE; all_assets AT; all_assets CH; } | LC_ALL=C sort)"
must equal "control: the database holds the 15 assets the personas remember" "$(assets_held)" "${ASSETS}"

echo "==> 2. list, beside the running server"
on list --json
JSON="${C_OUT}"
equal "list: exit code" "${C_RC}" 0
must equal "list: every jar, 15 cookies under their proxies" "$(listed)" "${FULL}"
equal "list: no cookie has a value member" "$(jq '[.cookies[] | has("value")] | any' <<< "${JSON}")" false
equal "list: value_bytes is the length of the value" "$(jq --compact-output '[.cookies[].value_bytes] | unique' <<< "${JSON}")" "[${#W[de.sid]}]"
equal "list: each jar names the persona of its proxy" \
    "$(jq --arg de "${PROXY[de]} ${PERSONA[de]}" --arg at "${PROXY[at]} ${PERSONA[at]}" --arg ch "${PROXY[ch]} ${PERSONA[ch]}" \
        '[.cookies[] | "\(.proxy) \(.persona)"] | unique == ([$de, $at, $ch] | sort)' <<< "${JSON}")" true
clean "list --json: holds no value and no ETag" "${JSON}${C_ERR}"
on list
equal "list, table: 15 lines say the value's length instead" "$(grep --count --fixed-strings "(${#W[de.sid]} bytes, --show-values)" <<< "${C_OUT}")" 15
clean "list, table: holds no value" "${C_OUT}"
equal "list --proxy: that jar alone" "$(listed --proxy "${PROXY[de]}")" "$(full_jar de)"
UNDER="$(for who in "${WHOS[@]}"; do rows "${who}:try-a.test/sid" "${who}:try-a.test/dom" "${who}:sub.try-a.test/sub"; done | LC_ALL=C sort)"
equal "list --domain: the domain and its subdomains, not xtry-a.test" "$(listed --domain try-a.test)" "${UNDER}"
equal "list --domain: upper case and a leading dot" "$(listed --domain .TRY-A.Test)" "${UNDER}"
equal "list --domain of a subdomain: not the parent's cookies" "$(listed --domain sub.try-a.test)" \
    "$(rows de:sub.try-a.test/sub at:sub.try-a.test/sub ch:sub.try-a.test/sub)"
equal "list --proxy --domain: both" "$(listed --proxy "${PROXY[at]}" --domain try-a.test)" \
    "$(rows at:try-a.test/sid at:try-a.test/dom at:sub.try-a.test/sub)"
equal "no show_values event for listings without values" "$(events cookies.show_values)" 0

echo "==> 3. list --show-values"
on list --show-values --json
equal "show-values: exit code" "${C_RC}" 0
equal "show-values: each cookie has its persona's own value" \
    "$(scrub "${C_OUT}" | jq --raw-output --arg de "${PROXY[de]}" --arg at "${PROXY[at]}" --arg ch "${PROXY[ch]}" \
        '{($de): "de", ($at): "at", ($ch): "ch"} as $m | [.cookies[] | .value == "<\($m[.proxy]).\(.name)>"] | "\(length) \(all)"')" "15 true"
on list --show-values --proxy "${PROXY[at]}" --domain try-a.test --json
equal "show-values of one jar and domain: three values" "$(jq '[.cookies[].value] | length' <<< "${C_OUT}")" 3
on list --show-values --domain sub.try-a.test
equal "show-values, table: the three values asked for and no other" "$(leaks "${C_OUT}" | tr ' ' '\n' | grep . | LC_ALL=C sort | tr '\n' ' ')" "at.sub ch.sub de.sub "
equal "show-values: one event each, with filter and number" \
    "$(sql "SELECT COALESCE(target, '-'), COALESCE(details->>'proxy', '-'), COALESCE(details->>'domain', '-'), details->>'cookies' FROM audit_events WHERE action = 'cookies.show_values' ORDER BY at")" \
    "-|-|-|15
${PROXY[at]}|${PROXY[at]}|try-a.test|3
-|-|sub.try-a.test|3"

echo "==> 4. clear beside the running server"
refused() {
    local what="$1"
    shift
    on clear "$@"
    equal "clear ${what} beside the server: fails, says why, prints no result" \
        "$([ "${C_RC}" -ne 0 ] && echo failed) $(said 'a kage server is running on this database') '${C_OUT}'" "failed 1 ''"
}
refused "--domain" --domain try-a.test
refused "--proxy" --proxy "${PROXY[de]}"
refused "--proxy --domain" --proxy "${PROXY[at]}" --domain try-b.test --json
equal "refused: every cookie is still there" "$(listed)" "${FULL}"
equal "refused: every remembered asset is still there" "$(assets_held)" "${ASSETS}"
equal "refused: no cookies.clear event" "$(events cookies.clear)" 0
visit_all 0
for who in "${WHOS[@]}"; do
    must equal "control ${who}: the sites get every cookie and every asset is revalidated" "$(state "${who}")" \
        "$(want dom,sid kept dom,sub kept xx kept oth kept)"
done

echo "==> 5. stopped: clear --domain"
stop_kage
off list --json
must equal "control: list works with the server stopped and shows 15" "$(jq '.cookies | length' <<< "${C_OUT}")" 15
off clear
equal "clear without a filter: fails and says what to give" "$([ "${C_RC}" -ne 0 ] && echo failed) $(said 'say what to clear')" "failed 1"
off list --json
equal "clear without a filter: nothing is gone" "$(jq '.cookies | length' <<< "${C_OUT}") $(assets_held | wc -l)" "15 12"
off clear --domain .Try-A.Test --json
equal "clear --domain: exit code" "${C_RC}" 0
must equal "clear --domain: 9 cookies and 9 assets, said so" \
    "$(jq --compact-output '{proxy, domain, deleted, assets_deleted}' <<< "${C_OUT}")" \
    '{"proxy":null,"domain":"try-a.test","deleted":9,"assets_deleted":9}'
clean "clear --domain: the output holds no value" "${C_OUT}${C_ERR}"
start_kage
equal "after it: the jars keep xtry-a.test and try-b.test only" "$(listed)" \
    "$(for who in "${WHOS[@]}"; do rows "${who}:xtry-a.test/xx" "${who}:try-b.test/oth"; done | LC_ALL=C sort)"
equal "after it: the assets of try-a.test and below are forgotten, the others held" "$(assets_held)" \
    "$({ for c in DE AT CH; do assets_of "${c}" xtry-a.test=1 try-b.test=1; done; } | LC_ALL=C sort)"
visit_all 0
for who in "${WHOS[@]}"; do
    equal "after clear --domain, ${who}: what the sites get" "$(state "${who}")" "$(want none forgot none forgot xx kept oth kept)"
done

echo "==> 6. stopped: clear --proxy, and --proxy with --domain"
stop_kage
off clear --proxy "${PROXY[de]}"
equal "clear --proxy: exit code" "${C_RC}" 0
must equal "clear --proxy: the sentence says what went" "${C_OUT}" \
    "deleted 2 cookies in the jar of proxy ${PROXY[de]}
forgot 5 remembered assets of the same scope"
off clear --proxy "${PROXY[at]}" --domain TRY-B.test --json
equal "clear --proxy --domain: exit code" "${C_RC}" 0
equal "clear --proxy --domain: one cookie and one asset" \
    "$(jq --compact-output '{proxy, domain, deleted, assets_deleted}' <<< "${C_OUT}")" \
    "{\"proxy\":\"${PROXY[at]}\",\"domain\":\"try-b.test\",\"deleted\":1,\"assets_deleted\":1}"
start_kage
equal "after it: at keeps xtry-a.test, ch both, de nothing" "$(listed)" \
    "$(rows at:xtry-a.test/xx ch:xtry-a.test/xx ch:try-b.test/oth)"
equal "after it: the assets" "$(assets_held)" \
    "$({ assets_of AT try-a.test=2 sub.try-a.test=1 xtry-a.test=1; all_assets CH; } | LC_ALL=C sort)"
visit_all 0
equal "after it, de: nothing sent, every asset asked anew" "$(state de)" "$(want none forgot none forgot none forgot none forgot)"
equal "after it, at: only try-b.test lost" "$(state at)" "$(want none kept none kept xx kept none forgot)"
equal "after it, ch: nothing lost" "$(state ch)" "$(want none kept none kept xx kept oth kept)"

echo "==> 7. stopped: everything, one proxy after another"
stop_kage
gone() {
    off clear --proxy "${PROXY[$1]}" --json
    equal "clear --proxy of $1: cookies and assets deleted" "${C_RC} $(jq --raw-output '"\(.deleted) \(.assets_deleted)"' <<< "${C_OUT}")" "0 $2"
}
gone de "0 5"
gone at "1 5"
gone ch "2 5"
off list
equal "everything cleared: list says so" "${C_OUT}" "no cookies stored"
equal "everything cleared: no asset and no pending change is left" \
    "$(sql "SELECT (SELECT count(*) FROM http_cookies), (SELECT count(*) FROM http_assets), (SELECT count(*) FROM http_cookie_changes)")" "0|0|0"
start_kage
visit_all 0
for who in "${WHOS[@]}"; do
    equal "after everything, ${who}: no cookie, every asset anew" "$(state "${who}")" "$(want none forgot none forgot none forgot none forgot)"
done

echo "==> 8. the trail and the logs"
equal "audit: one cookies.clear per clear, with proxy, domain and counts" \
    "$(sql "SELECT COALESCE(target, '-'), COALESCE(details->>'proxy', '-'), COALESCE(details->>'domain', '-'), details->>'deleted', details->>'assets_deleted' FROM audit_events WHERE action = 'cookies.clear' ORDER BY at")" \
    "-|-|try-a.test|9|9
${PROXY[de]}|${PROXY[de]}|-|2|5
${PROXY[at]}|${PROXY[at]}|try-b.test|1|1
${PROXY[de]}|${PROXY[de]}|-|0|5
${PROXY[at]}|${PROXY[at]}|-|1|5
${PROXY[ch]}|${PROXY[ch]}|-|2|5"
TRAIL="$(sql "SELECT row_to_json(a) FROM audit_events a")"
must equal "control: the trail read has the cookie events" "$(grep --count 'cookies\.' <<< "${TRAIL}")" 9
clean "no audit event holds a value or an ETag" "${TRAIL}"
clean "kage's log holds no value and no ETag" "$(klog kage)"
clean "what the commands wrote to stderr holds no value and no ETag" "$(cat "${WORK}/stderr.all")"
finish
