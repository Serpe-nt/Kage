#!/usr/bin/env bash
# try: what a page's scripts fetched, through the API, both engines: filter, cut, inline or artifact, binary, under way, 60
# limit: 25m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# A site of its own: try-a.test for chromium, try-b.test for firefox. It says
# what it was asked (REQ path address), and the sums of what it sends.
cat > "${OUT}/site.mjs" <<'JS'
import http from 'node:http';
import { createHash } from 'node:crypto';

const pad = (times) => Buffer.from('{"pad":"' + 'abcdefghij'.repeat(times) + '"}');
const big = pad(30000);
const huge = pad(50000);
const bin = Buffer.from(Array.from({ length: 4096 }, (_, at) => at % 256));
const digits = Buffer.from('0123456789'.repeat(300));
const accents = Buffer.from('\u00e9'.repeat(1500));
const sum = (key, data) => console.log('SUM', key, data.length, createHash('sha256').update(data).digest('hex'));
sum('big', big);
sum('huge-cut', huge.subarray(0, 400000));
sum('bin', bin);

const json = 'application/json';
const answers = {
  '/o/one': [json, Buffer.from('{"one":1}')],
  '/a/small': [json, Buffer.from('{"word":"small"}')],
  '/a/xhr': ['Application/JSON; charset=utf-8', Buffer.from('{"by":"XMLHttpRequest"}')],
  '/a/plain': ['text/plain', Buffer.from('not wanted')],
  '/a/big': [json, big],
  '/a/huge': [json, huge],
  '/a/bin': ['application/octet-stream', bin],
  '/c/done': [json, Buffer.from('{"done":true}')],
  '/t/json': [json, Buffer.from('{"plain":"json"}')],
  '/t/problem': ['application/problem+json', Buffer.from('{"title":"problem"}')],
  '/t/csv': ['text/csv', Buffer.from('a,b\n1,2\n')],
};

const many = (prefix) =>
  `for (let i = 1; i <= 60; i += 1) await (await fetch('/${prefix}/' + i)).text();`;
const read = (path) => `await (await fetch('${path}')).arrayBuffer();`;
const scripts = {
  '/page/o': read('/o/one'),
  '/page/mix':
    read('/a/small') +
    `await new Promise((ok, no) => { const x = new XMLHttpRequest(); x.open('GET', '/a/xhr'); x.onload = ok; x.onerror = no; x.send(); });` +
    ['/a/plain', '/a/big', '/a/huge', '/a/bin'].map(read).join(''),
  '/page/m60': many('m60'),
  '/page/m50': many('m50'),
  '/page/types': ['/t/json', '/t/problem', '/t/csv'].map(read).join(''),
  // The last two are never whole while the page is there: one gets no answer,
  // one gets its headers and then its body for 200 s.
  '/page/under': read('/c/done') + `fetch('/c/never').catch(() => {}); await fetch('/c/drip');`,
};
const page = (script) =>
  `<!doctype html><html><head><meta charset="utf-8"><title>data</title></head><body><h1>MARK-080</h1>` +
  `<script>(async () => { ${script} document.body.setAttribute('data-done', '1'); })()` +
  `.catch((e) => { document.body.setAttribute('data-done', 'error'); document.body.append(String(e)); });</script></body></html>`;

http
  .createServer((req, res) => {
    const path = new URL(req.url, 'http://x').pathname;
    console.log('REQ', path, (req.socket.remoteAddress ?? '').replace(/^::ffff:/, ''));
    const send = (type, data) => {
      res.writeHead(200, { 'content-type': type, 'content-length': data.length });
      res.end(data);
    };
    if (scripts[path]) return send('text/html; charset=utf-8', Buffer.from(page(scripts[path])));
    if (answers[path]) return send(...answers[path]);
    const nth = /^\/m(?:60|50)\/(\d+)$/.exec(path);
    if (nth) {
      const i = Number(nth[1]);
      if (i === 1) return send(json, digits);
      if (i === 2) return send(json, accents);
      return send(json, Buffer.from(`{"i":${i}}`));
    }
    if (path === '/c/never') return;
    if (path === '/c/drip') {
      res.writeHead(200, { 'content-type': json, 'content-length': 2000 });
      res.flushHeaders();
      let sent = 0;
      const timer = setInterval(() => {
        res.write('1234567890');
        sent += 10;
        if (sent >= 2000) {
          clearInterval(timer);
          res.end(() => console.log('DRIP-DONE', path));
        }
      }, 1000);
      res.on('close', () => clearInterval(timer));
      return;
    }
    res.writeHead(404).end();
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
JS
serve try-a.test "${OUT}/site.mjs" || exit 3
serve try-b.test "${OUT}/site.mjs" || exit 3

# --- helpers of this try --------------------------------------------------

# ask <engine> <host> <page> [xhr member]: a level 2 fetch with `xhr`, in BODY.
# A 202 is followed to its result.
ask() {
    local json
    json="$(jq -cn --arg url "http://$2/page/$3" --arg engine "$1" --argjson xhr "${4:-null}" \
        '{url: $url, level: 2, persona: {engines: [$engine]}, "include": ["dom", "headers", "xhr"],
          wait: {until: "load", selector: "body[data-done]"}, timeout_ms: 60000, max_retries: 0}
         + (if $xhr == null then {} else {xhr: $xhr} end)')"
    call POST /v1/fetch "${json}"
    if [ "${STATUS}" = 202 ]; then
        local id end=$((SECONDS + 240))
        id="$(value '.id // .request_id')"
        note "202: carried on, asking for the result"
        while [ "${STATUS}" = 202 ] && [ "${SECONDS}" -lt "${end}" ]; do
            sleep 2
            call GET "/v1/results/${id}"
        done
    fi
    printf '%s' "${BODY}" > "${OUT}/answer-$1-$3${4:+-filtered}.json"
    note "$1 $3: HTTP ${STATUS} after ${TOOK} s, $(value '"outcome \(.outcome), reason \(.reason), kept \(.xhr.responses | length), dropped \(.xhr.dropped)"')"
}
# one <path>: the listed responses whose address ends so, as a JSON array.
one() { jq -c --arg p "$1" '[.xhr.responses[]? | select(.url | endswith($p))]' <<< "${BODY}" 2> /dev/null; }
# held <response json> <file>: puts what the response holds into the file.
# HOW: inline, artifact, none, or `other` where `body` is no text.
held() {
    local id code
    : > "$2"
    id="$(jq -r '.body_artifact // empty' <<< "$1")"
    if [ -n "${id}" ]; then
        code="$(curl --silent --max-time 30 --header "Authorization: Bearer $(client)" --output "$2" --write-out '%{http_code}' "$(base)/v1/artifacts/${id}")"
        HOW=artifact
        [ "${code}" = 200 ] || HOW="artifact answered HTTP ${code}"
    else
        case "$(jq -r '.body | type' <<< "$1")" in
        string) jq -j '.body' <<< "$1" > "$2"; HOW=inline ;;
        null) HOW=none ;;
        *) HOW=other ;;
        esac
    fi
}
sum_of() { served try-a.test | awk -v key="$1" '$1 == "SUM" && $2 == key { print $4 }'; }
sha() { sha256sum "$1" | cut -d ' ' -f 1; }
# hits <host> <path>: how often the site was asked for it.
hits() { served "$1" | awk -v p="$2" '$1 == "REQ" && $2 == p' | wc -l | tr -d ' '; }
# the_page <what>: the page's own result did not suffer.
the_page() {
    check "$1: the page's own result is whole" \
        '.outcome == "ok" and .status == 200 and .truncated == false and (.missing | length) == 0 and ((.dom_html // "") | contains("data-done=\"1\""))' \
        "$(jq -c '{outcome, reason, status, truncated, missing, dom_html}' <<< "${BODY}" 2> /dev/null)"
}
# shape <what>: every listed response has every part, and its body in one place.
shape() {
    check "$1: every response listed is valid, with its body in exactly one place" \
        '(.xhr.dropped | type) == "number" and (.xhr.responses | all(
            (.url | type) == "string" and .method == "GET" and (.kind == "xhr" or .kind == "fetch") and .status == 200
            and (.content_type | type) == "string" and (.content_type | contains(";") | not)
            and (.bytes | type) == "number" and (.truncated | type) == "boolean"
            and ((.body != null) != (.body_artifact != null))))' \
        "$(jq -c '.xhr | .responses |= map(if (.body | type) == "string" then .body |= .[0:40] else . end) | .responses |= .[0:8]' <<< "${BODY}" 2> /dev/null)"
}

F='{"content_types":["application/json"],"max_bytes":100000}'

for engine in chromium firefox; do
    host=try-a.test
    [ "${engine}" = firefox ] && host=try-b.test
    echo "==> ${engine}: the ordinary case"
    ask "${engine}" "${host}" o "${F}"
    check "${engine}: one fetch() of JSON is kept, with its body" \
        '.outcome == "ok" and .persona.engine == "'"${engine}"'" and (.xhr.responses | length) == 1 and .xhr.dropped == 0 and .xhr.responses[0].body == "{\"one\":1}"'
    [ "${HELD}" = true ] || { note "${engine}: the ordinary case fails, the rest of this engine is left out"; continue; }

    echo "==> ${engine}: types, sizes, a binary body"
    ask "${engine}" "${host}" mix '{"content_types":["application/json","application/octet-stream"],"max_bytes":400000}'
    the_page "${engine} mix"
    shape "${engine} mix"
    check "${engine}: the five that match are listed, the text/plain one is not and is not counted as dropped" \
        '([.xhr.responses[].url | sub("^http://[^/]+"; "")] | sort) == ["/a/big", "/a/bin", "/a/huge", "/a/small", "/a/xhr"] and .xhr.dropped == 0' \
        "$(jq -c '{dropped: .xhr.dropped, urls: [.xhr.responses[]?.url]}' <<< "${BODY}" 2> /dev/null)"
    check "${engine}: XMLHttpRequest is 'xhr', fetch() is 'fetch', the type has no parameters" \
        '(.[0].kind == "xhr") and (.[0].content_type | ascii_downcase) == "application/json" and .[0].body == "{\"by\":\"XMLHttpRequest\"}"' "$(one /a/xhr)"
    check "${engine}: the small one is whole" '.[0] | .kind == "fetch" and .body == "{\"word\":\"small\"}" and .truncated == false and .bytes == 16' "$(one /a/small)"

    big="$(one /a/big | jq -c '.[0]')"
    held "${big}" "${OUT}/${engine}-big.bin"
    equal "${engine}: a text of 300010 bytes comes as an artifact" "${HOW}" artifact
    equal "${engine}: and it is what the site sent" "$(sha "${OUT}/${engine}-big.bin")" "$(sum_of big)"
    check "${engine}: and it is not said to be cut" '.truncated == false and .bytes == 300010' "$(jq -c 'del(.body)' <<< "${big}")"

    huge="$(one /a/huge | jq -c '.[0]')"
    held "${huge}" "${OUT}/${engine}-huge.bin"
    check "${engine}: one over max_bytes is said to be cut, its size at least what is held" \
        '.truncated == true and .bytes >= 400000 and .bytes <= 500010' "$(jq -c 'del(.body)' <<< "${huge}")"
    equal "${engine}: what is held of it is its first 400000 bytes (${HOW})" \
        "$(wc -c < "${OUT}/${engine}-huge.bin" | tr -d ' ') $(sha "${OUT}/${engine}-huge.bin")" "400000 $(sum_of huge-cut)"

    bin="$(one /a/bin | jq -c '.[0]')"
    held "${bin}" "${OUT}/${engine}-bin.bin"
    note "binary body came as: ${HOW}"
    equal "${engine}: a binary body can be had byte for byte (${HOW})" "$(sha "${OUT}/${engine}-bin.bin")" "$(sum_of bin)"
    [ "${HELD}" = true ] || note "$(head -c 600 <<< "${bin}")"

    asked_once=yes
    for path in /page/mix /a/small /a/xhr /a/plain /a/big /a/huge /a/bin; do
        [ "$(hits "${host}" "${path}")" = 1 ] || asked_once="no: ${path} asked $(hits "${host}" "${path}") times"
    done
    equal "${engine}: the site was asked once for the page and for each of its requests" "${asked_once}" yes
    equal "${engine}: the page and its requests came from one address" \
        "$(served "${host}" | awk '$1 == "REQ" && ($2 == "/page/mix" || $2 ~ /^\/a\//) { print $3 }' | sort -u | wc -l | tr -d ' ')" 1

    id="$(value .id)"
    sent="$(jq -S -c .xhr <<< "${BODY}")"
    call GET "/v1/results/${id}"
    equal "${engine}: the stored result has the same xhr" "$(jq -S -c .xhr <<< "${BODY}" 2> /dev/null)" "${sent}"

    echo "==> ${engine}: 60 of them, two longer than max_bytes"
    ask "${engine}" "${host}" m60 '{"content_types":["application/json"],"max_bytes":1001}'
    the_page "${engine} m60"
    shape "${engine} m60"
    check "${engine}: all 60 are kept and none dropped" \
        '([.xhr.responses[].url | sub(".*/"; "") | tonumber] | sort) == [range(1; 61)] and .xhr.dropped == 0' \
        "$(jq -c '{dropped: .xhr.dropped, urls: [.xhr.responses[]?.url]}' <<< "${BODY}" 2> /dev/null)"
    check "${engine}: each of the 58 short ones is its own" \
        '[.xhr.responses[] | (.url | sub(".*/"; "") | tonumber) as $i | select($i > 2) | .truncated == false and .body == "{\"i\":\($i)}"] | length == 58 and all'
    check "${engine}: one of 3000 bytes of text is its first 1001, said to be cut" \
        '.[0] | .truncated == true and .body == ("0123456789" * 100 + "0") and .bytes >= 1001 and .bytes <= 3000' "$(one /m60/1)"
    check "${engine}: one cut in the middle of a letter is still text, said to be cut" \
        '.[0] | .truncated == true and (.body | type) == "string" and (.body | rtrimstr("\ufffd")) == ("é" * 500) and .bytes >= 1001 and .bytes <= 3000' "$(one /m60/2)"
    equal "${engine}: the site was asked for 60, each once" \
        "$(served "${host}" | awk '$1 == "REQ" && $2 ~ /^\/m60\// { c[$2]++ } END { for (p in c) { n++; if (c[p] != 1) bad++ }; print n + 0, bad + 0 }')" "60 0"

    echo "==> ${engine}: 60 with max_responses 50"
    ask "${engine}" "${host}" m50 '{"content_types":["application/json"],"max_bytes":1001,"max_responses":50}'
    the_page "${engine} m50"
    check "${engine}: the first 50 are kept and 10 are counted as dropped" \
        '([.xhr.responses[].url | sub(".*/"; "") | tonumber] | sort) == [range(1; 51)] and .xhr.dropped == 10' \
        "$(jq -c '{dropped: .xhr.dropped, urls: [.xhr.responses[]?.url]}' <<< "${BODY}" 2> /dev/null)"

    echo "==> ${engine}: patterns of types (the sidecar's contract: /* and +json)"
    ask "${engine}" "${host}" types '{"content_types":["+json","text/*"],"max_bytes":1000}'
    check "${engine}: '+json' and 'text/*' keep problem+json and text/csv, not application/json" \
        '.outcome == "ok" and ([.xhr.responses[].url | sub("^http://[^/]+"; "")] | sort) == ["/t/csv", "/t/problem"] and .xhr.dropped == 0' \
        "$(jq -c '{status: .status, code, field, outcome, xhr}' <<< "${BODY}" 2> /dev/null)"

    echo "==> ${engine}: include xhr with no xhr member (the documents say nothing: noted)"
    ask "${engine}" "${host}" o
    expect 200 "${engine}: include xhr alone is accepted"
    note "xhr: $(jq -c '.xhr' <<< "${BODY}" 2> /dev/null | head -c 500)"

    echo "==> ${engine}: two still under way as the page is captured"
    ask "${engine}" "${host}" under '{"content_types":["application/json"],"max_bytes":100000}'
    drip_done="$(served "${host}" | grep --count '^DRIP-DONE')"
    if [ "$(hits "${host}" /c/never)" -ge 1 ] && [ "$(hits "${host}" /c/drip)" -ge 1 ] && [ "${drip_done}" = 0 ]; then
        note "met: both were asked and neither body was whole when the answer came"
        the_page "${engine} under way"
        equal "${engine}: the answer did not wait for them (under 45 s, ${TOOK} s)" \
            "$(awk -v took="${TOOK}" 'BEGIN { print (took < 45) ? "yes" : "no" }')" yes
        check "${engine}: the finished one is whole" '.[0] | .body == "{\"done\":true}" and .truncated == false' "$(one /c/done)"
        check "${engine}: the one without an answer has no body" 'all(.body == null and .body_artifact == null)' "$(one /c/never)"
        check "${engine}: of the one still arriving no part is given as the whole" \
            'all((.body == null and .body_artifact == null) or .truncated == true)' "$(one /c/drip)"
        check "${engine}: the one still arriving is said somewhere: listed, or counted as dropped" \
            '([.xhr.responses[] | select(.url | endswith("/c/drip"))] | length) == 1 or .xhr.dropped >= 1' \
            "$(jq -c '.xhr' <<< "${BODY}" 2> /dev/null)"
        note "the two under way: $(one /c/drip) $(one /c/never)"
    else
        not_met "${engine}: two requests under way at the capture (never $(hits "${host}" /c/never), drip $(hits "${host}" /c/drip), drip done ${drip_done}, HTTP ${STATUS} $(head -c 600 <<< "${BODY}" | tr '\n' ' '))"
    fi
done

echo "==> a filter by address, which no document knows"
call POST /v1/fetch '{"url":"http://try-a.test/page/refused","level":2,"include":["xhr"],"xhr":{"content_types":["application/json"],"url_patterns":["*/a/*"]}}'
problem 422 validation_failed "an unknown member of xhr is refused, not ignored"
equal "and the site was not asked" "$(hits try-a.test /page/refused)" 0

if [ -f "${OUT}/.failed" ]; then
    for service in kage browser-chromium browser-firefox; do
        echo "--- ${service}, its last lines"
        klog "${service}" | tail -n 30
    done
    for host in try-a.test try-b.test; do
        echo "--- ${host}, what it was asked (last lines)"
        served "${host}" | tail -n 30
    done
fi
finish
