#!/usr/bin/env bash
# try: method, body and the four headers of a body over 301, 302, 303, 307 and 308, at levels 0 and 1
# limit: 20m
set -uo pipefail
source "${QA3}/lib.sh"

cleanup() {
    local name
    for name in try-a.test try-b.test try-c.test; do docker rm --force "qa3-${WORLD}-${name}" > /dev/null 2>&1; done
}
trap cleanup EXIT

word() { echo "w$(head -c 6 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
TYPE="application/x-qa049-$(word)"
ENCODING="identity"
LANGUAGE="de-$(word | head -c 5)"
LOCATION="/loc-$(word)"
SENT_BODY="field=$(word)"

# --- the sites -------------------------------------------------------------
# /r/<level>/<status>/<method>/<same|other> answers that status, to the /t/ of
# the same words: on the same origin, or on the origin given for that level.
# Level 0 has try-a.test and try-b.test, level 1 try-c.test alone (ports 80 and
# 8080): a site that level 0 asked has a scout, and level 1 is not led to it.
cat > "${OUT}/sites.mjs" <<'JS'
import http from 'node:http';
const other = { 0: 'http://try-b.test', 1: 'http://try-c.test:8080' };
const page = '<html><head><title>Done</title></head><body><h1>Done</h1><p>The end of the way, a page with a few plain words on it.</p></body></html>';
let listening = 0;
for (const port of [80, 8080]) {
  http
    .createServer((req, res) => {
      const chunks = [];
      req.on('data', (chunk) => chunks.push(chunk));
      req.on('end', () => {
        const body = Buffer.concat(chunks).toString('utf8');
        console.log('REQ ' + JSON.stringify({ method: req.method, url: req.url, headers: req.headers, body }));
        const redirect = /^\/r\/([01])\/(30[12378])\/([A-Z]+)\/(same|other)$/.exec(req.url);
        if (redirect) {
          const [, level, status, , scope] = redirect;
          const location = (scope === 'other' ? other[level] : '') + req.url.replace('/r/', '/t/');
          res.writeHead(Number(status), { location, 'content-length': '0', 'cache-control': 'no-store' });
          res.end();
          return;
        }
        const known = req.url.startsWith('/t/') || req.url.startsWith('/plain/');
        res.writeHead(known ? 200 : 404, {
          'content-type': 'text/html; charset=utf-8',
          'content-length': String(Buffer.byteLength(page)),
          'cache-control': 'no-store',
        });
        res.end(page);
      });
    })
    .listen(port, '0.0.0.0', () => {
      listening += 1;
      if (listening === 2) console.log('listening');
    });
}
JS

up || exit 3
must ready 180
serve try-a.test "${OUT}/sites.mjs" || exit 3
serve try-b.test "${OUT}/sites.mjs" || exit 3
serve try-c.test "${OUT}/sites.mjs" || exit 3

# seen <path>: what the sites were asked under exactly that path, as a JSON list.
seen() {
    { served try-a.test; served try-b.test; served try-c.test; } | sed -n 's/^REQ //p' \
        | jq --compact-output --slurp --arg p "$1" '[.[] | select(.url == $p)]'
}
# shape <request>: its method, body, framing and the four headers, each against what was sent.
shape() {
    jq --raw-output --arg b "${SENT_BODY}" --arg t "${TYPE}" --arg e "${ENCODING}" --arg l "${LANGUAGE}" --arg o "${LOCATION}" '
        def h($n; $v): .headers[$n] as $x | if $x == null then "absent" elif $x == $v then "kept" else "other" end;
        def framed:
            if .body == "" then (.headers["content-length"] // "0") == "0" and .headers["transfer-encoding"] == null
            else .headers["content-length"] == (.body | utf8bytelength | tostring) or .headers["transfer-encoding"] != null end;
        "\(.method) body=\(if .body == $b then "whole" elif .body == "" then "none" else "other" end)"
        + " framed=\(if framed then "yes" else "no" end)"
        + " type=\(h("content-type"; $t)) encoding=\(h("content-encoding"; $e))"
        + " language=\(h("content-language"; $l)) location=\(h("content-location"; $o))"' <<< "$1"
}
all_headers() {
    jq --null-input --compact-output --arg t "${TYPE}" --arg e "${ENCODING}" --arg l "${LANGUAGE}" --arg o "${LOCATION}" \
        '{"Content-Type": $t, "Content-Encoding": $e, "Content-Language": $l, "Content-Location": $o}'
}
# members <level> <method> <body or empty> <headers>: the further members of a fetch.
members() {
    local json
    json="$(jq --null-input --compact-output --arg m "$2" --arg b "$3" --argjson h "$4" --argjson level "$1" \
        '{method: $m, headers: $h}
         + (if $b == "" then {} else {body: $b} end)
         + (if $level == 1 then {persona: {engines: ["firefox"]}} else {} end)')"
    printf '%s' "${json:1:-1}"
}

# probe <level>: without a redirect all four headers and the body arrive. Sets
# PROBED to true when the level can be tried.
probe() {
    local level="$1" path="/plain/$1/probe" got site=try-a.test
    [ "${level}" = 1 ] && site=try-c.test
    fetch "http://${site}${path}" "${level}" "$(members "${level}" POST "${SENT_BODY}" "$(all_headers)")"
    got="$(seen "${path}")"
    PROBED=false
    equal "level ${level}, control without a redirect: answered" "${STATUS} $(value .outcome)" "200 ok"
    [ "${HELD}" = true ] || { note "answer: $(head -c 600 <<< "${BODY}")"; return 0; }
    equal "level ${level}, control without a redirect: method, body and all four headers arrive" \
        "$(shape "$(jq --compact-output '.[-1]' <<< "${got}")")" \
        "POST body=whole framed=yes type=kept encoding=kept language=kept location=kept"
    [ "${HELD}" = true ] && PROBED=true
}

# cell <level> <status> <method> <same|other>
cell() {
    local level="$1" status="$2" method="$3" scope="$4"
    local site=try-a.test body="" to_host from to target first want_first want_then got_first got_then answer want_answer
    [ "${level}" = 1 ] && site=try-c.test
    [ "${method}" = POST ] && body="${SENT_BODY}"
    from="/r/${level}/${status}/${method}/${scope}"
    to="/t/${level}/${status}/${method}/${scope}"
    to_host="${site}"
    if [ "${scope}" = other ]; then
        if [ "${level}" = 0 ]; then to_host=try-b.test; else to_host=try-c.test:8080; fi
    fi

    local carried="body=none"
    [ "${method}" = POST ] && carried="body=whole"
    want_first="${method} ${carried} framed=yes type=kept encoding=kept language=kept location=kept"
    if [ "${method}" = POST ] && [[ "${status}" == 30[123] ]]; then
        want_then="GET body=none framed=yes type=absent encoding=absent language=absent location=absent"
    elif [ "${scope}" = other ]; then
        want_then="${method} ${carried} framed=yes type=kept encoding=absent language=kept location=absent"
    else
        want_then="${want_first}"
    fi

    fetch "http://${site}${from}" "${level}" "$(members "${level}" "${method}" "${body}" "$(all_headers)")"
    answer="${STATUS} $(value .outcome) level=$(value .level) redirects=$(value '.redirects | length') final=$(value .final_url)"
    want_answer="200 ok level=${level} redirects=1 final=http://${to_host}${to}"
    first="$(seen "${from}")"
    target="$(seen "${to}")"
    got_first="asked $(jq length <<< "${first}")x: $(shape "$(jq --compact-output '.[0] // {headers: {}, body: ""}' <<< "${first}")")"
    got_then="asked $(jq length <<< "${target}")x at $(jq --raw-output '.[0].headers.host // "nobody"' <<< "${target}"): $(shape "$(jq --compact-output '.[0] // {headers: {}, body: ""}' <<< "${target}")")"

    equal "level ${level}, ${status}, ${method}, to ${scope} origin" \
        "answer: ${answer}"$'\n'"first: ${got_first}"$'\n'"target: ${got_then}" \
        "answer: ${want_answer}"$'\n'"first: asked 1x: ${want_first}"$'\n'"target: asked 1x at ${to_host}: ${want_then}"
    if [ "${HELD}" != true ]; then note "answer body: $(head -c 400 <<< "${BODY}")"; fi
    TABLE+=("L${level} ${status} ${method} ${scope}: ${got_then}")
}

# no_body_on <level> <method>: a body is a POST's (OpenAPI). Refused with
# nothing sent, or sent without the body: both are in order.
no_body_on() {
    local level="$1" method="$2" site=try-a.test path got
    [ "${level}" = 1 ] && site=try-c.test
    path="/plain/${level}/body-on-${method}"
    fetch "http://${site}${path}" "${level}" "$(members "${level}" "${method}" "${SENT_BODY}" "$(all_headers)")"
    got="$(seen "${path}")"
    note "level ${level}, ${method} with a body: HTTP ${STATUS} $(value '.code // .outcome'), the site was asked $(jq length <<< "${got}")x"
    equal "level ${level}, ${method} with a body: refused with nothing sent, or answered with no body sent" \
        "$(jq --raw-output --arg s "${STATUS}" \
            'if ($s | startswith("4")) and length == 0 then "yes" elif $s == "200" and length == 1 and .[0].body == "" then "yes" else "no" end' <<< "${got}")" \
        yes
}

TABLE=()
PROBED=false

echo "==> level 0, to another origin (inside one origin: crates/kage-http/tests/plain.rs has it)"
probe 0
if [ "${PROBED}" = true ]; then
    for status in 301 302 303 307 308; do
        for method in GET HEAD POST; do cell 0 "${status}" "${method}" other; done
    done
    no_body_on 0 GET
    no_body_on 0 HEAD
else
    not_met "level 0: the control did not hold, its table was not made"
fi

echo "==> level 1, inside one origin and to another"
probe 1
if [ "${PROBED}" = true ]; then
    for scope in same other; do
        for status in 301 302 303 307 308; do
            for method in GET HEAD POST; do cell 1 "${status}" "${method}" "${scope}"; done
        done
    done
    no_body_on 1 GET
    no_body_on 1 HEAD
else
    not_met "level 1: the control did not hold, its table was not made"
fi

echo "==> what the target got"
for line in "${TABLE[@]}"; do note "${line}"; done
finish
