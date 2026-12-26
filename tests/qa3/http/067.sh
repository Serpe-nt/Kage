#!/usr/bin/env bash
# try: pages in odd encodings read at level 0, at level 1 and by both browsers, and the four compared
# limit: 40m
#
# From the documents: "The http path reads a body in the encoding a browser takes for it, so that
# levels 0 and 1 read what levels 2 and 3 read" (docs/01-spec.md 9), a byte order mark "wins over any
# declaration" (9), and "the artifact keeps the bytes as they came" (docs/runbooks/api.md).
set -uo pipefail
source "${QA3}/lib.sh"

TMP="$(mktemp --directory /tmp/qa3-067.XXXXXX)"
trap 'rm -rf "${TMP}"' EXIT
mkdir -p "${OUT}/read"

broken() { touch "${OUT}/.broken"; echo "BROKEN $*"; exit 3; }
command -v iconv > /dev/null || broken "no iconv"

# --- the words ------------------------------------------------------------

# Per script: a title, three sentences, a word for the addresses.
words() {
    case "$1" in
    ru) T='Погода в городе' W='мир'
        S='Сегодня в городе тепло и ясно, и жители гуляют в парке. Завтра ожидается небольшой дождь, поэтому возьмите зонт. Привет всем читателям нашей страницы.' ;;
    ja) T='日本語の題名' W='天気'
        S='今日はとても良い天気なので、公園を散歩しました。明日は雨が降るかもしれないので、傘を持って行きましょう。これは普通の日本語の文章です。' ;;
    zh) T='中文标题𠀀' W='天气'
        S='今天天气很好，我们去公园散步。明天可能会下雨，请记得带伞。这是一个很少见的汉字𠀀，它需要四个字节。' ;;
    de) T='Grüße aus München' W='Straße'
        S='Müller wohnt in einer schönen Straße in München. Über die Brücke führt ein Weg zur Bäckerei. Schöne Grüße an alle Leser dieser Seite.' ;;
    mix) T='Müller 日本 Привет' W='Straße'
        S='Müller wohnt in München und liest 日本語 am Morgen. Привет всем читателям этой страницы сегодня. Über die Brücke führt ein Weg zur schönen Bäckerei.' ;;
    *) broken "no words for $1" ;;
    esac
}

# html <head extra>: the page of the words of now.
html() {
    printf '<!doctype html><html><head>%s<title>%s</title></head><body><main><h1>%s</h1><p>%s</p><p>%s</p><p><a href="/p/%s">%s</a> <a href="/s?q=%s">%s %s</a></p></main></body></html>' \
        "$1" "${T}" "${T}" "${S}" "${S}" "${W}" "${W}" "${W}" "${T}" "${W}"
}

# --- the pages ------------------------------------------------------------

NAMES=()
declare -A HOST TYPE EXPECT KIND TITLE SENTENCE REFERENCE
# add <name> <host letter> <content-type json> <iconv encoding> <bom: none|8|le|be> <expect: words|agree> <kind: html|other|xhtml> <text>
add() {
    local name="$1" file="${TMP}/$1.bytes"
    case "$5" in
    none) : > "${file}" ;;
    8) printf '\xef\xbb\xbf' > "${file}" ;;
    le) printf '\xff\xfe' > "${file}" ;;
    be) printf '\xfe\xff' > "${file}" ;;
    esac
    printf '%s' "$8" | iconv --from-code=UTF-8 --to-code="$4" >> "${file}" || broken "iconv could not write ${name}"
    [ "$(stat --format=%s "${file}")" -gt 60 ] || broken "${name} has no bytes"
    NAMES+=("${name}")
    HOST[${name}]="page-$2.test"
    TYPE[${name}]="$3"
    EXPECT[${name}]="$6"
    KIND[${name}]="$7"
    TITLE[${name}]="${T}"
    SENTENCE[${name}]="${S%%。*}"
    SENTENCE[${name}]="${SENTENCE[${name}]%%. *}"
    # Which browser's level 2 an undeclared page is held against (spec 9).
    REFERENCE[${name}]=both
}

H='"text/html"'
words de
add control-utf8 a '"text/html; charset=utf-8"' UTF-8 none words html "$(html '')"
add utf8-bom-undeclared a "${H}" UTF-8 8 words html "$(html '')"
add utf8-bom-header-lies a '"text/html; charset=windows-1252"' UTF-8 8 words html "$(html '')"
words mix
add utf16le-bom a "${H}" UTF-16LE le words html "$(html '')"
add utf16be-bom-header-lies a '"text/html; charset=windows-1251"' UTF-16BE be words html "$(html '')"
add utf16le-header b '"text/html; charset=utf-16le"' UTF-16LE none words html "$(html '')"
add utf16be-header b '"text/html; charset=utf-16be"' UTF-16BE none words html "$(html '')"
add utf16-header b '"text/html; charset=utf-16"' UTF-16LE none words html "$(html '')"
words ru
add header-against-meta b '"text/html; charset=koi8-r"' KOI8-R none words html "$(html '<meta charset="windows-1251">')"
add meta-koi8 b "${H}" KOI8-R none words html "$(html '<meta charset="koi8-r">')"
add quoted-double c '"text/html; charset=\"koi8-r\""' KOI8-R none words html "$(html '')"
add quoted-single c "\"text/html; charset='koi8-r'\"" KOI8-R none agree html "$(html '')"
add two-charsets c '"text/html; charset=koi8-r; charset=windows-1251"' KOI8-R none agree html "$(html '')"
add two-charsets-first-unknown c '"text/html; charset=x-nothing; charset=koi8-r"' KOI8-R none agree html "$(html '<meta charset="windows-1251">')"
add two-header-lines c '["text/html; charset=windows-1251","text/html; charset=koi8-r"]' KOI8-R none agree html "$(html '')"
add unknown-label d '"text/html; charset=x-nothing"' KOI8-R none words html "$(html '<meta charset="koi8-r">')"
words ja
add eucjp-header d '"text/html; charset=EUC-JP"' EUC-JP none words html "$(html '')"
add eucjp-http-equiv d "${H}" EUC-JP none words html "$(html '<meta http-equiv="Content-Type" content="text/html; charset=euc-jp">')"
words zh
add gb18030-meta d "${H}" GB18030 none words html "$(html '<meta charset="gb18030">')"
# An XML declaration in a page that is served as HTML, and nothing else that declares.
words de
add xml-declaration-in-html e "${H}" UTF-8 none agree html "<?xml version=\"1.0\" encoding=\"utf-8\"?>$(html '')"
words ru
add xhtml-declared e '"application/xhtml+xml"' KOI8-R none words xhtml \
    "<?xml version=\"1.0\" encoding=\"koi8-r\"?><html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>${T}</title></head><body><main><p>${S}</p><p>${S}</p></main></body></html>"
add xml-declared e '"application/xml"' KOI8-R none words other \
    "<?xml version=\"1.0\" encoding=\"koi8-r\"?><page><title>${T}</title><text>${S}</text></page>"
words ja
add textxml-declared e '"text/xml"' EUC-JP none words other \
    "<?xml version=\"1.0\" encoding=\"EUC-JP\"?><page><title>${T}</title><text>${S}</text></page>"
words de
add json-latin1-declared e '"application/json; charset=iso-8859-1"' ISO-8859-1 none agree other "{\"title\":\"${T}\",\"text\":\"${S}\"}"
add json-latin1-undeclared e '"application/json"' ISO-8859-1 none agree other "{\"title\":\"${T}\",\"text\":\"${S}\"}"
add text-utf8-bom e '"text/plain"' UTF-8 8 words other "${T}. ${S}"
# Last and on a site of its own: a browser may judge this one a broken page.
words mix
add utf16le-undeclared f "${H}" UTF-16LE none agree html "$(html '')"
REFERENCE[utf16le-undeclared]=firefox

# --- the world ------------------------------------------------------------

up || exit 3
ready 180 3

LEVELS=(l0 l1 firefox chromium)
INCLUDE='"include":["raw","extract","headers"]'

# read_at <name> <level label>: fetches and keeps what was read.
read_at() {
    local name="$1" label="$2" url="http://${HOST[$1]}:8091/p067/$1"
    case "${label}" in
    l0) fetch "${url}" 0 "${INCLUDE}" ;;
    l1) fetch "${url}" 1 "${INCLUDE}" ;;
    *) fetch "${url}" 2 "\"persona\":{\"engines\":[\"${label}\"]},${INCLUDE}" ;;
    esac
    jq --compact-output --arg status "${STATUS}" '{
        http: $status, outcome, reason, code, level,
        engine: ((.attempts // []) | last | .engine),
        no_extract: (.extract == null),
        title: .extract.title, text: .extract.text,
        path: [(.extract.links // [])[] | select(.url | contains("/p/")) | {url, text}],
        query: [(.extract.links // [])[] | select(.url | contains("/s?")) | .url],
        raw: (if .raw_body == null then null else (.raw_body | ltrimstr("\ufeff")) end),
        artifact: .artifacts.raw_body,
        types: [(.headers // [])[] | select((.name | ascii_downcase) == "content-type") | .value]
    }' <<< "${BODY}" > "${OUT}/read/${name}.${label}.json" 2> /dev/null \
        || echo "{\"http\":\"${STATUS}\",\"outcome\":null}" > "${OUT}/read/${name}.${label}.json"
}
of() { jq --compact-output --raw-output "$3" "${OUT}/read/$1.$2.json"; }
short() { of "$1" "$2" '{title, text: (.text // "" | .[0:90]), path, raw_start: (.raw // "" | .[0:140]), no_extract}'; }

QUERY_DIFF=''
QUERY_SEEN=0

for name in "${NAMES[@]}"; do
    echo "==> ${name} (${HOST[${name}]}, Content-Type ${TYPE[${name}]})"
    path="/p067/${name}"
    bytes="${TMP}/${name}.bytes"
    page "$(jq --null-input --compact-output --arg path "${path}" --argjson type "${TYPE[${name}]}" \
        --arg body "$(base64 --wrap=0 "${bytes}")" '{path: $path, headers: {"content-type": $type}, body: $body, base64: true}')" || broken "the page ${name} was not programmed"

    for label in "${LEVELS[@]}"; do read_at "${name}" "${label}"; done

    # Controls: the site was asked by all four, each level was what it says.
    equal "${name}: control: the site was asked once or more by each of the four" "$([ "$(asked "${path}")" -ge 4 ] && echo yes || asked "${path}")" yes
    got=''
    for label in "${LEVELS[@]}"; do
        got="${got}${label}=$(of "${name}" "${label}" '"\(.outcome)/\(.level)/\(.engine)"') "
    done
    equal "${name}: every level gets the page, by the client it was asked of" "${got}" \
        "l0=ok/0/null l1=ok/1/$(of "${name}" l1 .engine) firefox=ok/2/firefox chromium=ok/2/chromium "
    if [ "$(of "${name}" l0 .outcome)" != ok ]; then not_met "${name}: nothing to compare with"; continue; fi
    if [ "${name}" = two-header-lines ]; then
        equal "${name}: control: the site sent two Content-Type lines" "$(of "${name}" l0 '.types | length')" 2
    fi

    # Level 0 says what was written.
    if [ "${EXPECT[${name}]}" = words ]; then
        said="$(of "${name}" l0 '.raw // ""')"
        if [[ "${said}" == *"${SENTENCE[${name}]}"* ]]; then pass "${name}: level 0 raw_body says what was written"; else fail "${name}: level 0 raw_body says what was written" "$(short "${name}" l0)"; fi
        if [ "${KIND[${name}]}" = html ]; then
            equal "${name}: level 0 extract.title is the title written" "$(of "${name}" l0 .title)" "${TITLE[${name}]}"
        fi
    else
        check "${name}: control: level 0 has a body as text" '(.raw // "" | length) > 20' "$(cat "${OUT}/read/${name}.l0.json")"
        note "level 0 reads: $(short "${name}" l0)"
    fi
    if [ "${KIND[${name}]}" = other ]; then
        equal "${name}: extract is null at every level (no HTML document)" \
            "$(for label in "${LEVELS[@]}"; do of "${name}" "${label}" .no_extract; done | tr '\n' ' ')" "true true true true "
    fi

    # The other three read what level 0 reads.
    for label in l1 firefox chromium; do
        if [ "${REFERENCE[${name}]}" = firefox ] && [ "${label}" = chromium ]; then
            note "chromium is not held against level 0 here (spec 9, the two detectors): $(short "${name}" chromium)"
            continue
        fi
        [ "$(of "${name}" "${label}" .outcome)" = ok ] || continue
        differs=''
        for field in title text path raw no_extract; do
            [ "$(of "${name}" l0 ".${field}")" = "$(of "${name}" "${label}" ".${field}")" ] || differs="${differs}${field} "
        done
        if [ -z "${differs}" ]; then
            pass "${name}: ${label} reads what level 0 reads (title, text, path link, raw_body)"
        else
            fail "${name}: ${label} reads what level 0 reads; differs: ${differs}" \
                "level 0:  $(short "${name}" l0)"$'\n'"${label}: $(short "${name}" "${label}")"
        fi
    done

    # The link with a query, gathered for one check at the end.
    if [ "${KIND[${name}]}" = html ] && [ "${REFERENCE[${name}]}" = both ]; then
        first="$(of "${name}" l0 '.query[0] // "none"')"
        if [ "${first}" != none ]; then
            QUERY_SEEN=$((QUERY_SEEN + 1))
            for label in firefox chromium; do
                other="$(of "${name}" "${label}" '.query[0] // "none"')"
                [ "${first}" = "${other}" ] || QUERY_DIFF="${QUERY_DIFF}${name} ${label}: level 0 ${first} | level 2 ${other}"$'\n'
            done
        fi
    fi

    # What was stored is what the site sent.
    wrong=''
    for label in "${LEVELS[@]}"; do
        [ "$(of "${name}" "${label}" .outcome)" = ok ] || continue
        id="$(of "${name}" "${label}" '.artifact // empty')"
        if [ -z "${id}" ]; then wrong="${wrong}${label}: no raw_body artifact"$'\n'; continue; fi
        stored="${TMP}/${name}.${label}.stored"
        code="$(curl --silent --max-time 30 --header "Authorization: Bearer $(client)" --output "${stored}" --write-out '%{http_code}' "$(base)/v1/artifacts/${id}")" || true
        if [ "${code}" != 200 ]; then wrong="${wrong}${label}: HTTP ${code} for the artifact"$'\n'; continue; fi
        cmp --silent "${bytes}" "${stored}" || wrong="${wrong}${label}: sent $(stat --format=%s "${bytes}") bytes starting $(head -c 6 "${bytes}" | od -An -tx1 | tr -d ' \n'), stored $(stat --format=%s "${stored}") starting $(head -c 6 "${stored}" | od -An -tx1 | tr -d ' \n')"$'\n'
    done
    if [ -z "${wrong}" ]; then pass "${name}: the stored raw_body is the bytes the site sent, at every level"; else fail "${name}: the stored raw_body is the bytes the site sent, at every level" "${wrong}"; fi
done

echo "==> links with a query in a page of another encoding (spec 9)"
if [ "${QUERY_SEEN}" -lt 5 ]; then
    not_met "too few pages gave a link with a query at level 0 (${QUERY_SEEN})"
elif [ -z "${QUERY_DIFF}" ]; then
    pass "a link with a query is named alike at level 0 and by both browsers, on ${QUERY_SEEN} pages"
else
    fail "a link with a query is named alike at level 0 and by both browsers, on ${QUERY_SEEN} pages" "${QUERY_DIFF}"
fi

finish
