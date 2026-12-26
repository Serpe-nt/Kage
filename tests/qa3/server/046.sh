#!/usr/bin/env bash
# try: a fresh key's first hour by the OpenAPI document alone: a page at every level with every include, each answer held against the live schema, against its later GET, and each artifact read back
# limit: 40m
# The numbers in the checks are those of agents/046.md, "Expected"; P1 to P6
# are the places where the documents promise two things, only recorded here.
set -uo pipefail
source "${QA3}/lib.sh"
source "${HERE}/books.sh"

up || exit 3
client_key "fetch,sessions" || { _bench "no fresh key"; exit 3; }

# --- the validator -----------------------------------------------------------
# The schema of the live document; a member that no `properties` names fails,
# but where `additionalProperties` says the object is open.
cat > "${OUT}/validate.py" <<'PY'
import json, re, sys
from datetime import datetime

doc = json.load(open(sys.argv[1], encoding="utf-8"))
schemas = doc["components"]["schemas"]
TIME = re.compile(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)$")
UUID = re.compile(r"^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$")


def parts(s):
    yield s
    if "$ref" in s:
        yield from parts(schemas[s["$ref"].split("/")[-1]])
    for one in s.get("allOf", []):
        yield from parts(one)


def is_a(v, t):
    if t == "null":
        return v is None
    if t == "boolean":
        return isinstance(v, bool)
    if t == "integer":
        return isinstance(v, int) and not isinstance(v, bool)
    if t == "number":
        return isinstance(v, (int, float)) and not isinstance(v, bool)
    return isinstance(v, {"string": str, "object": dict, "array": list}[t])


def check(s, v, path, out):
    all_parts = list(parts(s))
    for x in all_parts:
        for key in ("oneOf", "anyOf"):
            if key in x:
                tries = []
                for variant in x[key]:
                    errs = []
                    check(variant, v, path, errs)
                    if not errs:
                        return
                    tries.append((variant.get("type") == "null", errs))
                out.extend(sorted(tries, key=lambda t: t[0])[0][1])
                return
    for x in all_parts:
        if "type" in x:
            types = x["type"] if isinstance(x["type"], list) else [x["type"]]
            if not any(is_a(v, t) for t in types):
                out.append(f"{path}: not {types}: {json.dumps(v)[:120]}")
                return
    for x in all_parts:
        if "enum" in x and v not in x["enum"]:
            out.append(f"{path}: {v!r} is not of the enum")
        if isinstance(v, str):
            if x.get("format") == "date-time":
                try:
                    if not TIME.match(v):
                        raise ValueError
                    datetime.strptime(v[:19], "%Y-%m-%dT%H:%M:%S")
                except ValueError:
                    out.append(f"{path}: not an RFC 3339 time: {v!r}")
            if x.get("format") == "uuid" and not UUID.match(v):
                out.append(f"{path}: not a uuid: {v!r}")
        if is_a(v, "number"):
            if "minimum" in x and v < x["minimum"]:
                out.append(f"{path}: {v} is under {x['minimum']}")
            if "maximum" in x and v > x["maximum"]:
                out.append(f"{path}: {v} is over {x['maximum']}")
    if isinstance(v, dict):
        props, required, more = {}, [], []
        for x in all_parts:
            props.update(x.get("properties", {}))
            required += x.get("required", [])
            if "additionalProperties" in x:
                more.append(x["additionalProperties"])
        for name in required:
            if name not in v:
                out.append(f"{path}.{name}: required and not there")
        for name, value in v.items():
            if name in props:
                check(props[name], value, f"{path}.{name}", out)
            elif any(a is True for a in more):
                pass
            elif any(isinstance(a, dict) for a in more):
                check(next(a for a in more if isinstance(a, dict)), value, f"{path}.{name}", out)
            elif props:
                out.append(f"{path}.{name}: a member the document does not name")
    if isinstance(v, list):
        for x in all_parts:
            if "items" in x:
                for i, value in enumerate(v):
                    check(x["items"], value, f"{path}[{i}]", out)


errors = []
check(schemas[sys.argv[2]], json.load(open(sys.argv[3], encoding="utf-8")), "$", errors)
print("\n".join(errors[:20]), end="")
PY

curl --silent --max-time 20 "$(base)/openapi.json" > "${OUT}/openapi.json"
equal "2: the server's /openapi.json is the committed document" \
    "$(jq -S . "${OUT}/openapi.json" | sha256sum)" "$(jq -S . "${QA_REPO}/crates/kage-api/openapi.json" | sha256sum)"

wrong_with() { # <schema> <json>: what is wrong with it, nothing when it holds
    printf '%s' "$2" > "${OUT}/v.json"
    python3 -I "${OUT}/validate.py" "${OUT}/openapi.json" "$1" "${OUT}/v.json" 2>&1
}
valid() { # <what> <schema> [json]
    local errors
    errors="$(wrong_with "$2" "${3-${BODY}}")"
    if [ -z "${errors}" ]; then pass "$1"; else fail "$1" "${errors}"; fi
}
header() { grep -i -m 1 "^$1:" <<< "${2-${HEADERS}}" | sed 's/^[^:]*: *//' | tr -d '\r'; }

# --- the page ----------------------------------------------------------------

{
    printf '%s' '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Harbour ledger</title>'
    printf '%s' '<meta name="description" content="A ledger of the harbour."><meta property="og:title" content="Harbour ledger OG">'
    printf '%s' '<link rel="canonical" href="/canon">'
    printf '%s' '<script type="application/ld+json">{"@type":"Article","headline":"Ledger","datePublished":"2026-03-04T05:06:07+02:00"}</script>'
    printf '%s' '</head><body><nav><a href="/nav">Elsewhere</a></nav><main><article><h1 id="top">Harbour ledger</h1><h2 id="boats">Boats</h2>'
    for n in $(seq 1 24); do
        printf '<p>Entry %s. The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them and write the boats into the ledger.</p>' "${n}"
    done
    printf '%s' '<p><a href="/next" rel="nofollow">The next page</a></p></article></main><div id="late">waiting</div><script>'
    printf '%s' 'console.log("ledger-console-line");'
    printf '%s' 'const late = document.getElementById("late");'
    printf '%s' 'fetch("/api/items").then((r) => r.json()).then((d) => { late.textContent = "items:" + d.items.length; late.setAttribute("data-items", "1"); });'
    printf '%s' 'fetch("/api/big").then((r) => r.text()).then((t) => { late.setAttribute("data-big", String(t.length)); });'
    printf '%s' '</script></body></html>'
} > "${OUT}/served.html"

# program: a JSON answer of the responder from stdin (a body over 128 KiB is
# no argument of a command).
program() {
    dc exec -T world node -e "let t='';process.stdin.on('data',(c)=>t+=c).on('end',()=>fetch('http://qa.kage.test:8091/__set',{method:'POST',body:t}).then((r)=>r.text()).then(console.log,(e)=>{console.error(String(e));process.exit(1)}))"
}
ITEMS='{"items":[1,2]}'
page "$(jq -nc --arg body "${ITEMS}" '{path:"/api/items",body:$body,headers:{"content-type":"application/json","cache-control":"no-store"}}')" || exit 3
[ "$(jq -nc '{path:"/api/big",body:({pad:("x"*300000)}|tostring),headers:{"content-type":"application/json","cache-control":"no-store"}}' | program)" = ok ] || { _bench "no big answer"; exit 3; }
serve_page() { # <path>
    page "$(jq -nc --arg path "$1" --rawfile body "${OUT}/served.html" \
        '{path:$path,body:$body,headers:{"content-type":"text/html; charset=utf-8","set-cookie":"ledger=sekret-value; Path=/"}}')" || exit 3
}

# --- one fetch: the answer, its GET, its artifacts ---------------------------

TAGS=() PATHS=()
has() { jq -e --arg one "$2" '(.include_asked | index($one)) != null' "${OUT}/$1.asked.json" > /dev/null; }

# same_as_get <tag>: 5: the document again, only `advisories` aside.
same_as_get() {
    local id
    id="$(jq -r .id "${OUT}/$1.post.json")"
    call GET "/v1/results/${id}"
    expect 200 "5 ($1): GET /v1/results/{id} is 200"
    printf '%s' "${BODY}" > "${OUT}/$1.get.json"
    valid "1 ($1): the GET answer conforms" FetchResult
    local differs
    differs="$(diff <(jq -S 'del(.advisories)' "${OUT}/$1.post.json") <(jq -S . "${OUT}/$1.get.json") | cut -c 1-240 | head -n 30)"
    if [ -z "${differs}" ]; then pass "5 ($1): the GET says what the POST said"; else fail "5 ($1): the GET says what the POST said" "${differs}"; fi
}

# artifact <tag> <kind> <id> <engine>
artifact() {
    local tag="$1" kind="$2" id="$3" engine="$4" plain zipped type etag etag_zipped
    local file="${OUT}/${tag}.${kind}"
    plain="$(curl --silent --max-time 60 --dump-header "${file}.head" --output "${file}" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${id}")"
    zipped="$(curl --silent --max-time 60 --dump-header "${file}.gz.head" --output "${file}.gz" --write-out '%{http_code}' \
        --header "Authorization: Bearer $(client)" --header 'Accept-Encoding: gzip' "$(base)/v1/artifacts/${id}")"
    equal "16 (${tag} ${kind}): both reads are 200" "${plain} ${zipped}" "200 200"
    [ "${plain}" = 200 ] || return 0
    local head_plain head_zipped
    head_plain="$(tr -d '\r' < "${file}.head")"
    head_zipped="$(tr -d '\r' < "${file}.gz.head")"
    type="$(header content-type "${head_plain}")"
    etag="$(header etag "${head_plain}")"
    etag_zipped="$(header etag "${head_zipped}")"
    note "${tag} ${kind}: $(stat -c %s "${file}") B, ${type}, etag ${etag:0:14}.., gzip: '$(header content-encoding "${head_zipped}")' $(stat -c %s "${file}.gz") B"
    equal "16 (${tag} ${kind}): nosniff" "$(header x-content-type-options "${head_plain}")" nosniff
    case "$(header content-security-policy "${head_plain}")" in
    *sandbox*) pass "16 (${tag} ${kind}): a sandboxing CSP" ;;
    *) fail "16 (${tag} ${kind}): a sandboxing CSP" "${head_plain}" ;;
    esac
    case "${etag}" in
    '"'?*'"') pass "16 (${tag} ${kind}): a strong ETag" ;;
    *) fail "16 (${tag} ${kind}): a strong ETag" "${head_plain}" ;;
    esac
    equal "16 (${tag} ${kind}): no encoding for a client that takes none" "$(header content-encoding "${head_plain}")" ""
    if [ "$(header content-encoding "${head_zipped}")" = gzip ]; then
        if gunzip -c < "${file}.gz" | cmp -s - "${file}"; then pass "16 (${tag} ${kind}): gzip unpacks to the same bytes"; else fail "16 (${tag} ${kind}): gzip unpacks to the same bytes"; fi
        case "${etag_zipped}" in
        *'-gzip"') pass "16 (${tag} ${kind}): the gzip form has its own ETag" ;;
        *) fail "16 (${tag} ${kind}): the gzip form has its own ETag" "plain ${etag}, gzip ${etag_zipped}" ;;
        esac
    else
        if cmp -s "${file}" "${file}.gz" && [ "${etag}" = "${etag_zipped}" ]; then pass "16 (${tag} ${kind}): as it is: the same bytes and ETag"; else fail "16 (${tag} ${kind}): as it is: the same bytes and ETag" "${etag} ${etag_zipped}"; fi
    fi
    case "${kind}" in
    dom_html)
        case "${type}" in text/html*) pass "16 (${tag} dom_html): text/html" ;; *) fail "16 (${tag} dom_html): text/html" "${type}" ;; esac
        if jq -j .dom_html "${OUT}/${tag}.post.json" | cmp -s - "${file}"; then pass "16 (${tag}): the dom_html artifact is the inline document"; else fail "16 (${tag}): the dom_html artifact is the inline document" "$(jq -j .dom_html "${OUT}/${tag}.post.json" | cmp - "${file}" 2>&1)"; fi
        ;;
    raw_body)
        case "${type}" in text/html*) pass "16 (${tag} raw_body): the media type the site named" ;; *) fail "16 (${tag} raw_body): the media type the site named" "${type}" ;; esac
        if cmp -s "${OUT}/served.html" "${file}"; then pass "16 (${tag}): the raw_body artifact is what the site sent"; else fail "16 (${tag}): the raw_body artifact is what the site sent" "$(cmp "${OUT}/served.html" "${file}" 2>&1)"; fi
        ;;
    screenshot)
        if [ "${engine}" = firefox ]; then
            equal "11 (${tag}): a firefox screenshot is a PNG and says so" "${type} $(head -c 4 "${file}" | tail -c 3)" "image/png PNG"
        else
            equal "11 (${tag}): a chromium screenshot is WebP and says so" "${type} $(head -c 12 "${file}" | tail -c 4)" "image/webp WEBP"
        fi
        ;;
    pdf) equal "16 (${tag} pdf): a PDF and says so" "${type} $(head -c 4 "${file}")" "application/pdf %PDF" ;;
    xhr)
        case "${type}" in application/json*) pass "16 (${tag} xhr body): application/json" ;; *) fail "16 (${tag} xhr body): application/json" "${type}" ;; esac
        equal "10 (${tag}): the big XHR body is whole" "$(jq -r '.pad | length' "${file}" 2> /dev/null)" 300000
        ;;
    esac
}

# one <tag> <host> <path> <level> <include as JSON, or ''> [more members]
one() {
    local tag="$1" host="$2" path="$3" level="$4" include="$5" more="${6:-}"
    local url="http://${host}:8091${path}" asked="${include}"
    if [ -z "${asked}" ]; then
        if [ "${level}" -lt 2 ]; then asked='["raw","headers"]'; else asked='["dom","headers"]'; fi
    else
        more="\"include\":${include}${more:+,${more}}"
    fi
    echo "==> ${tag}: level ${level}, include ${include:-left out}"
    jq -nc --argjson asked "${asked}" '{include_asked:$asked}' > "${OUT}/${tag}.asked.json"
    serve_page "${path}"
    fetch "${url}" "${level}" "${more}"
    note "${tag}: HTTP ${STATUS} in ${TOOK} s: $(value '[.outcome, .reason, .status, .persona.engine, (.attempts|length), .cached] | @json')"
    if [ "${STATUS}" = 202 ]; then
        valid "1 (${tag}): the 202 conforms" FetchAccepted
        not_met "5 (${tag}): answered 202, so there is no POST answer to compare"
        return 0
    fi
    expect 200 "13 (${tag}): the fetch is 200"
    [ "${STATUS}" = 200 ] || return 0
    printf '%s' "${BODY}" > "${OUT}/${tag}.post.json"
    TAGS+=("${tag}") PATHS+=("${path}")
    valid "1,2,3 (${tag}): the POST answer conforms" FetchResult
    local id request_id
    id="$(value .id)" request_id="$(header x-request-id)"
    equal "4 (${tag}): id is X-Request-Id" "${id}" "${request_id}"
    equal "4 (${tag}): a UUIDv7" "${id:14:1}" 7
    check "4 (${tag}): finished, at the level asked" ".state == \"finished\" and .level == ${level}"
    check "13 (${tag}): a page that loaded" ".outcome == \"ok\" and .status == 200 and .final_url == \"${url}\" and .redirects == [] and .truncated == false and .reason == null and .block == null and .retry_at == null and .download == null and .cached == false and .cached_at == null"
    check "13 (${tag}): nothing missing" '.missing == []'
    equal "20 (${tag}): the site was asked once" "$(asked "${path}")" 1
    check "7 (${tag}): no seed for this key" '[.. | objects | select(has("seed"))] == []'
    local engine
    engine="$(value '.persona.engine // ""')"

    case "${level}" in
    0)
        check "6 (${tag}): no persona, a plain attempt from the pool" '.persona == null and .behavior == null and (.attempts | length >= 1 and all(.persona == null and .engine == null and .exit == "pool" and .render == "http"))'
        note "P5 (${tag}): pacing at level 0 is $(value '.pacing | @json')"
        ;;
    *)
        check "7 (${tag}): a persona's handle" '.persona.id | test("^p_[0-9a-f]{16}$")'
        check "7 (${tag}): the last attempt is that persona's" '.persona as $p | .attempts[-1] | .persona == $p.id and .engine == $p.engine and .exit == null'
        check "7 (${tag}): the path of level ${level}" ".attempts | all(.render == \"$([ "${level}" = 1 ] && echo http || echo browser)\")"
        check "14 (${tag}): pacing" '.pacing | (.applied | type == "string") and .request_ignored == false and .waited_ms >= 0'
        ;;
    esac
    if [ "${level}" -lt 2 ]; then
        check "15 (${tag}): no browser phases on the http path" '.timing.load_ms == null and .timing.dom_content_loaded_ms == null'
        check "8 (${tag}): no document, console or xhr on the http path" '.dom_html == null and .console == null and .xhr == null'
        [ "${level}" = 1 ] && check "7 (${tag}): level 1 is a firefox persona" '.persona.engine == "firefox" and .behavior == null'
    else
        check "15 (${tag}): no http-path phases in a browser" '.timing.connect_ms == null and .timing.tls_ms == null'
        note "${tag}: behavior $(value '.behavior | @json'), side_effects $(value '.side_effects | @json'), capture_notes $(value '.capture_notes | @json')"
        if [ "${level}" = 2 ]; then
            check "14 (${tag}): a still visit: no input, no scrolling, no patience, no consent" '.behavior | . != null and (.moves // 0) == 0 and (.notches // 0) == 0 and (.scroll_depth // 0) == 0 and .scroll_ended_by == null and .patience_ms == null and (has("consent") | not)'
        else
            check "14 (${tag}): a person's visit" '.behavior | . != null and .moves > 0 and .dwell_ms > 0 and .patience_ms > 0'
        fi
    fi

    # What each include gives, and that what was not asked is not there.
    if has "${tag}" raw; then
        if jq -j '.raw_body // ""' "${OUT}/${tag}.post.json" | cmp -s - "${OUT}/served.html"; then pass "10 (${tag}): raw_body is the page as sent"; else fail "10 (${tag}): raw_body is the page as sent" "$(value '.raw_body' | head -c 300)"; fi
        check "12 (${tag}): raw_body is kept" '.artifacts.raw_body != null'
    fi
    if has "${tag}" headers; then
        check "10 (${tag}): headers, the cookie's value redacted" '(.headers | type == "array" and any(.[]; (.name | ascii_downcase) == "content-type") and ([.[] | select((.name | ascii_downcase) == "set-cookie")] | length >= 1 and all(.value | contains("[redacted]")))) and ((.headers | tostring) | contains("sekret") | not)'
    else
        check "8 (${tag}): headers not asked, not there" '.headers == null'
    fi
    if has "${tag}" dom; then
        check "10 (${tag}): dom_html is the page's document" '.dom_html | contains("Harbour ledger") and contains("Entry 24")'
        case "${more}" in *data-items*) check "10 (${tag}): dom_html has what the script added" '.dom_html | contains("items:2")' ;; esac
        check "12 (${tag}): dom_html is kept" '.artifacts.dom_html != null'
    else
        check "8 (${tag}): dom not asked, no document and none kept" '.dom_html == null and .artifacts.dom_html == null'
    fi
    if ! has "${tag}" raw && [ "${level}" -ge 2 ]; then
        check "8 (${tag}): raw not asked, raw_body null" '.raw_body == null'
        note "P2 (${tag}): artifacts.raw_body without raw in include: $(value '.artifacts.raw_body != null')"
    fi
    if ! has "${tag}" extract; then check "8 (${tag}): extract not asked, null" '.extract == null'; fi
    if ! has "${tag}" console; then check "8 (${tag}): console not asked, null" '.console == null'; fi
    if ! has "${tag}" xhr; then check "8 (${tag}): xhr not asked, null" '.xhr == null'; fi
    if ! has "${tag}" screenshot; then check "8 (${tag}): no screenshot asked, none kept" '.artifacts.screenshot == null'; fi
    if ! has "${tag}" pdf; then check "8 (${tag}): no pdf asked, none kept" '.artifacts.pdf == null'; fi
    check "12 (${tag}): artifacts of the four kinds only" '(.artifacts | keys) - ["dom_html","raw_body","screenshot","pdf"] == []'
    if has "${tag}" console; then check "10 (${tag}): the console's line" '.console | any(.[]; (.text | contains("ledger-console-line")) and .level == "log")'; fi
    if has "${tag}" screenshot; then check "10 (${tag}): a screenshot, or a word why not" '.artifacts.screenshot != null or (.capture_notes | any(.[]; .capture == "screenshot"))'; fi
    if has "${tag}" pdf; then
        check "10 (${tag}): a pdf, or a word why not" '.artifacts.pdf != null or (.capture_notes | any(.[]; .capture == "pdf"))'
        check "11 (${tag}): the print's events are named" '(.side_effects | index("beforeprint")) != null and (.side_effects | index("afterprint")) != null'
        if [ "${engine}" = firefox ]; then check "11 (${tag}): a firefox PDF has a note" '.capture_notes | any(.[]; .capture == "pdf")'; fi
    fi
    if has "${tag}" xhr; then
        note "${tag}: xhr $(value '.xhr | {dropped, responses: [.responses[] | with_entries(if .key == "body" then .value |= (.[0:40]) else . end)]} | @json' | head -c 700)"
        check "10 (${tag}): the small XHR answer" ".xhr.responses | any(.[]; (.url | endswith(\"/api/items\")) and .method == \"GET\" and .kind == \"fetch\" and .status == 200 and (.content_type | startswith(\"application/json\")) and .bytes == ${#ITEMS} and .truncated == false and .body == $(jq -Rn --arg t "${ITEMS}" '$t'))"
        check "10 (${tag}): the big XHR answer is an artifact" '.xhr.responses | any(.[]; (.url | endswith("/api/big")) and .bytes == 300010 and .truncated == false and (.body_artifact | type == "string") and .body == null)'
        check "2 (${tag}): XHR members are those the document names" '[.xhr.responses[] | keys[]] - ["url","method","kind","status","content_type","bytes","truncated","body","body_artifact"] == []'
    fi
    if has "${tag}" extract; then
        case "${more}" in
        *'"links":false'*)
            check "10 (${tag}): links and markdown left out" '.extract.links == null and .extract.markdown == null and .extract.title == "Harbour ledger"'
            ;;
        *)
            check "10 (${tag}): what the page says" ".extract | .title == \"Harbour ledger\" and .description == \"A ledger of the harbour.\" and .lang == \"en\" and .canonical == \"http://${host}:8091/canon\" and .thin_content == false and .word_count > 80 and (.markdown | contains(\"Entry 24\")) and (.text | contains(\"Entry 24\")) and (.links | any(.[]; .url == \"http://${host}:8091/next\" and .rel == [\"nofollow\"] and .same_site)) and (.headings | any(.[]; .id == \"boats\" and .level == 2)) and .opengraph[\"og:title\"] == [\"Harbour ledger OG\"] and (.jsonld | length == 1) and .truncated == null"
            note "${tag}: published_at $(value .extract.published_at)"
            ;;
        esac
    fi

    same_as_get "${tag}"

    local kind art
    while read -r kind art; do
        [ -n "${art}" ] || continue
        artifact "${tag}" "${kind}" "${art}" "${engine}"
    done < <(jq -r '(.artifacts | to_entries[] | "\(.key) \(.value)"), (.xhr.responses[]? | select(.body_artifact) | "xhr \(.body_artifact)")' "${OUT}/${tag}.post.json")
}

# --- the validator can fail --------------------------------------------------

serve_page /proof
fetch "http://page-a.test:8091/proof" 0
expect 200 "a first fetch, for the validator's proof"
whole="${BODY}"
valid "1 (proof): a true answer passes the validator" FetchResult "${whole}"
baseline="$(wrong_with FetchResult "${whole}")"
for mutation in 'del(.cached)' '.zz_unknown = 1' '.outcome = "fine"' '.created_at = "yesterday"' '.attempts[0].zz = 1'; do
    seen="$(wrong_with FetchResult "$(jq -c "${mutation}" <<< "${whole}")")"
    if [ -n "${seen}" ] && [ "${seen}" != "${baseline}" ]; then pass "the validator sees ${mutation}"; else fail "the validator sees ${mutation}"; fi
done

# --- each level with each include --------------------------------------------

one l0 page-a.test /l0 0 '["raw","headers","extract"]' '"extract":{"links":true,"markdown":true}'
one l0d page-a.test /l0d 0 ''
one l1 page-b.test /l1 1 '["raw","headers","extract"]' '"persona":{"engines":["firefox"]}'
one l1d page-b.test /l1d 1 ''

wait_for='"wait":{"until":"load","selector":"#late[data-items][data-big]"}'
all='["dom","raw","headers","extract","xhr","screenshot","pdf","console"]'
one l2c page-c.test /l2c 2 "${all}" "\"persona\":{\"engines\":[\"chromium\"]},${wait_for},\"xhr\":{\"max_bytes\":2000000},\"screenshot\":{\"full_page\":true}"
if [ -f "${OUT}/l2c.post.json" ]; then check "11 (l2c): a full page on chromium names resize" '.side_effects | index("resize") != null' "$(cat "${OUT}/l2c.post.json")"; fi
one l2f page-e.test /l2f 2 "${all}" "\"persona\":{\"engines\":[\"firefox\"]},${wait_for},\"xhr\":{\"max_bytes\":2000000},\"screenshot\":{}"
one l3c page-d.test /l3c 3 "${all}" "\"persona\":{\"engines\":[\"chromium\"]},${wait_for},\"xhr\":{\"max_bytes\":2000000},\"behavior\":{\"scroll_depth\":0.4,\"dwell_ms\":2500}"
if [ -f "${OUT}/l3c.post.json" ]; then
    check "14 (l3c): the behavior was the request's" '.behavior.applied == "request" and .behavior.scroll_depth == 0.4 and .behavior.request_ignored == false' "$(cat "${OUT}/l3c.post.json")"
    check "11 (l3c): a visible viewport fires no resize" '.side_effects | index("resize") == null' "$(cat "${OUT}/l3c.post.json")"
fi
one l3f page-e.test /l3f 3 "${all}" "\"persona\":{\"engines\":[\"firefox\"]},${wait_for},\"xhr\":{\"max_bytes\":2000000}"
if [ -f "${OUT}/l3f.post.json" ]; then check "14 (l3f): the behavior was the policy's" '.behavior.applied == "policy"' "$(cat "${OUT}/l3f.post.json")"; fi
one l2d page-c.test /l2d 2 ''
one l3d page-d.test /l3d 3 ''
one l2x page-c.test /l2x 2 '["headers","extract"]' '"extract":{"links":false,"markdown":false}'
one l2r page-e.test /l2r 2 '["raw"]'

# --- a session ---------------------------------------------------------------

echo "==> a session, and a fetch in it"
call POST /v1/sessions '{"id":"first-hour","domain":"page-f.test"}'
expect 201 "a session is opened"
valid "1,2,3: the session conforms" SessionView
session_persona="$(value .persona.id)"
serve_page /s1
fetch "http://page-f.test:8091/s1" 2 '"session_id":"first-hour"'
expect 200 "a fetch in the session"
valid "1,2,3 (session): the POST answer conforms" FetchResult
check "13 (session): the session and its persona are named" ".session_id == \"first-hour\" and .persona.id == \"${session_persona}\" and .outcome == \"ok\""
printf '%s' "${BODY}" > "${OUT}/s1.post.json"
TAGS+=(s1) PATHS+=(/s1)
same_as_get s1
call GET /v1/sessions/first-hour
expect 200 "the session is read"
valid "1,2,3: the read session conforms" SessionView

# --- the cache ---------------------------------------------------------------

for level in 0 2; do
    echo "==> the cache at level ${level}"
    include='["raw","headers","extract"]'
    [ "${level}" = 2 ] && include='["dom","headers","extract","screenshot"]'
    serve_page "/k${level}"
    for turn in first second; do
        fetch "http://page-a.test:8091/k${level}" "${level}" "\"include\":${include},\"cache_ttl_s\":600"
        note "k${level} ${turn}: HTTP ${STATUS}: $(value '[.outcome, .reason, .cached, .cached_at, .artifacts, .pacing] | @json')"
        expect 200 "19 (k${level} ${turn}): 200"
        valid "1,2,3 (k${level} ${turn}): the POST answer conforms" FetchResult
        printf '%s' "${BODY}" > "${OUT}/k${level}${turn}.post.json"
        TAGS+=("k${level}${turn}") PATHS+=("/k${level}")
        same_as_get "k${level}${turn}"
    done
    check "19 (k${level}): the second came from the cache" '.cached == true and .cached_at != null and .attempts == []' "$(cat "${OUT}/k${level}second.post.json")"
    equal "19 (k${level}): the site was asked once in all" "$(asked "/k${level}")" 1
    same="$(jq -S '{outcome,status,final_url,redirects,headers,dom_html,raw_body,extract,behavior,console,side_effects,capture_notes,level,persona}' "${OUT}/k${level}first.post.json" "${OUT}/k${level}second.post.json" | jq -s '.[0] as $a | .[1] as $b | [$a | keys[] | select($a[.] != $b[.])]' -c)"
    equal "19 (k${level}): the same page, members that differ" "${same}" '[]'
    check "19 (k${level}): the hit waited for nobody" '.pacing == null or .pacing.waited_ms == 0' "$(cat "${OUT}/k${level}second.post.json")"
    both="$(jq -s '(.[0].artifacts | keys) == (.[1].artifacts | keys) and (([.[0].artifacts[]] - [.[1].artifacts[]]) == [.[0].artifacts[]])' "${OUT}/k${level}first.post.json" "${OUT}/k${level}second.post.json")"
    equal "19 (k${level}): artifacts of its own, of the same kinds" "${both}" true
    while read -r kind art; do
        [ -n "${art}" ] || continue
        status="$(curl --silent --max-time 30 --output "${OUT}/hit.${kind}" --write-out '%{http_code}' --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/${art}")"
        equal "19 (k${level} ${kind}): the hit's artifact is read" "${status}" 200
    done < <(jq -r '.artifacts | to_entries[] | "\(.key) \(.value)"' "${OUT}/k${level}second.post.json")
done

# --- an answer of the site that is no page ----------------------------------

echo "==> a 403 at level 0 and a 404 at level 2"
page '{"path":"/no","status":403,"body":"<h1>Forbidden</h1><p>Not for you.</p>"}'
fetch "http://other.qa.test:8091/no" 0
note "403: HTTP ${STATUS}: $(value '[.outcome, .reason, .status, .block, .missing] | @json')"
expect 200 "13 (403): a refusal of the site is 200"
valid "1,2,3 (403): the answer conforms" FetchResult
check "13 (403): the outcome says it" '.status == 403 and .outcome != "ok"'
printf '%s' "${BODY}" > "${OUT}/b403.post.json"
TAGS+=(b403) PATHS+=(/no)
equal "20 (403): at level 0 a block is the answer: asked once" "$(asked /no)" 1
same_as_get b403
page '{"path":"/gone","status":404,"body":"<h1>Gone</h1><p>Nothing is here.</p>"}'
fetch "http://page-f.test:8091/gone" 2 '"include":["dom","headers","extract","screenshot"]'
note "404: HTTP ${STATUS}: $(value '[.outcome, .reason, .status, .block, .missing, .artifacts] | @json')"
expect 200 "13 (404): a 404 of the site is 200"
valid "1,2,3 (404): the answer conforms" FetchResult
printf '%s' "${BODY}" > "${OUT}/b404.post.json"
TAGS+=(b404) PATHS+=(/gone)
note "404: the site was asked $(asked /gone) time(s)"
same_as_get b404

# --- where the documents promise two things ----------------------------------

echo "==> P1: dom at levels 0 and 1; P6: options without their include"
for level in 0 1; do
    fetch "http://page-a.test:8091/refused" "${level}" '"include":["dom"]'
    problem 422 level_include_conflict "9 (P1, level ${level}): dom is refused"
done
for option in screenshot pdf xhr; do
    serve_page "/p6${option}"
    fetch "http://page-d.test:8091/p6${option}" 2 "\"${option}\":{}"
    note "P6: ${option} options without the include: HTTP ${STATUS} $(value '[.code, .field, .outcome, .artifacts] | @json')"
done

# --- refusals ----------------------------------------------------------------

# refused <code> <what> <members of the body> [field]
refused() {
    call POST /v1/fetch "{\"url\":\"http://page-a.test:8091/refused\",$3}"
    problem 422 "$1" "18: $2"
    valid "1 (18: $2): the problem conforms" Problem
    check "17 (18: $2): a problem document" ".type == \"urn:kage:problem:$1\" and .status == 422 and .request_id == \"$(header x-request-id)\""
    equal "17 (18: $2): its media type" "$(header content-type)" application/problem+json
    if [ -n "${4:-}" ]; then equal "18: $2: the field" "$(value .field)" "$4"; fi
}
refused level_required "no level" '"max_retries":1'
refused validation_failed "level 4" '"level":4' level
refused validation_failed "an unknown member" '"level":0,"render":"browser"' render
refused level_needs_http "a POST at level 2" '"level":2,"method":"POST","body":"a=1","headers":{"Content-Type":"application/x-www-form-urlencoded"}'
refused level_needs_http "headers at level 3" '"level":3,"headers":{"X-One":"1"}'
refused level_kind_conflict "an xhr at level 2" '"level":2,"request_kind":"xhr"'
refused session_needs_persona "a session at level 0" '"level":0,"session_id":"first-hour"'
refused validation_failed "a persona at level 0" '"level":0,"persona":{"engines":["firefox"]}' persona
refused validation_failed "behavior at level 1" '"level":1,"behavior":{"scroll_depth":0}' behavior
refused validation_failed "behavior at level 2" '"level":2,"behavior":{"scroll_depth":0}' behavior
refused validation_failed "wait at level 1" '"level":1,"wait":{"until":"load"}' wait
refused validation_failed "pacing at level 0" '"level":0,"pacing":{"profile":"fast"}' pacing
refused timeout_too_short "a short timeout at level 2" '"level":2,"timeout_ms":14999'
refused level_include_conflict "console at level 0" '"level":0,"include":["console"]'
refused level_unavailable "level 1 on chromium alone" '"level":1,"persona":{"engines":["chromium"]}'
refused validation_failed "extract options without extract" '"level":0,"extract":{"links":false}' extract
equal "9,18: no refused request reached the site" "$(asked /refused)" 0

# --- whose it is -------------------------------------------------------------

echo "==> another key, no key, an admin, and what is not there"
other="$(stack key "${WORLD}" first-hour-other fetch)"
jobs_only="$(stack key "${WORLD}" first-hour-jobs jobs)"
auditor="$(stack key "${WORLD}" first-hour-admin admin,fetch)"
result="$(jq -r .id "${OUT}/l2c.post.json" 2> /dev/null)"
art="$(jq -r '.artifacts.dom_html' "${OUT}/l2c.post.json" 2> /dev/null)"
unknown=00000000-0000-7000-8000-000000000000
# said <status> <code> <what>
said() {
    problem "$1" "$2" "17: $3"
    valid "1 (17: $3): the problem conforms" Problem
    check "17 ($3): type, status and request id" ".type == \"urn:kage:problem:$2\" and .status == $1 and .request_id == \"$(header x-request-id)\""
}
if [ -n "${result}" ]; then
    call GET "/v1/results/${result}" '' "${other}"
    said 404 result_not_found "another key's result"
    call GET "/v1/artifacts/${art}" '' "${other}"
    said 404 artifact_not_found "another key's artifact"
    call GET "/v1/results/${result}" '' ''
    said 401 missing_key "no key"
    call GET "/v1/results/${result}" '' kage_0000_0000
    said 401 invalid_key "a wrong key"
    call GET "/v1/results/${result}" '' "${jobs_only}"
    said 403 scope_missing "a key without fetch"
    call GET "/v1/results/${result}" '' "${auditor}"
    expect 200 "17: an admin reads the result"
    errors="$(wrong_with FetchResult "${BODY}")"
    if [ -z "${errors}" ]; then pass "1 (admin): the admin's view conforms"; else fail "1 (admin): the admin's view conforms" "${errors}"; fi
    equal "17: the admin's artifact read" "$(curl --silent --max-time 30 --output /dev/null --write-out '%{http_code}' --header "Authorization: Bearer ${auditor}" "$(base)/v1/artifacts/${art}")" 200
    rm -f "${OUT}/v.json"
else
    not_met "17: there is no result of level 2 to ask another key for"
fi
call GET "/v1/results/${unknown}"
said 404 result_not_found "an id that is nobody's"
call GET /v1/artifacts/art_nothing
said 404 artifact_not_found "an artifact that is not there"
call GET /v1/results/abc
note "GET /v1/results/abc: HTTP ${STATUS} $(value '[.code, .detail] | @json')"

# --- later ---------------------------------------------------------------------

echo "==> every result again, after all of it"
late=''
for i in "${!TAGS[@]}"; do
    tag="${TAGS[$i]}"
    call GET "/v1/results/$(jq -r .id "${OUT}/${tag}.post.json")"
    if ! diff <(jq -S 'del(.advisories)' "${OUT}/${tag}.post.json") <(jq -S . <<< "${BODY}") > /dev/null; then late+="${tag} "; fi
    case "${PATHS[$i]}" in
    /no | /gone) ;;
    *) [ "$(asked "${PATHS[$i]}")" = 1 ] || late+="asked-again:${PATHS[$i]}($(asked "${PATHS[$i]}")) " ;;
    esac
done
equal "5,20: all still say the same, and no read asked the site" "${late}" ''
equal "20: nobody asked for /robots.txt" "$(pages_seen | jq '[.[] | select(.url == "/robots.txt")] | length')" 0

books
finish
