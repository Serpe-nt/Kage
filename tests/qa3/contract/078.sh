#!/usr/bin/env bash
# try: pages one byte under, at and over max_body_bytes, cuts inside 2-, 3- and 4-byte letters, half a pair in title and console; levels 0-3
# limit: 50m
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

# --- the pages: written once, so that the site and the checks share their bytes

cat > "${OUT}/make.py" <<'PY'
import base64, json, sys
out = sys.argv[1]
words = 'the page says one more word and then another one ' * 12
def page(title, body, script=''):
    return ('<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>%s</title></head><body>'
            '<main><h1>Cut</h1>%s</main>%s</body></html>') % (title, body, script)
# one e-acute, one euro sign and one emoji, in that order, near the end
cut = page('Cut', '<p>%s</p><p>Caf\u00e9 costs 3 \u20ac today \U0001F600 and that is all.</p>' % words)
half_js = r'''<script>
var high = "\uD83D", low = "\uDE00";
document.title = "Title " + high;
var p = document.getElementById("p");
p.setAttribute("title", "attr " + low);
p.appendChild(document.createTextNode(" text " + high));
console.log("line " + high);
console.warn(low + " tail");
console.log("after the halves");
</script>'''
half = page('before', '<p id="p">%s</p><p>END-OF-PAGE</p>' % words, half_js)
long_title = 'a' * 8191 + '\U0001F600' + 'zz'
title = page(long_title, '<p>%s</p>' % words)
console_js = r'''<script>
console.log("x".repeat(4096));
console.log("b".repeat(4097));
console.log("c".repeat(4095) + "\u00e9");
console.log("d".repeat(4094) + "\u00e9");
console.log("e".repeat(4093) + "\uD83D\uDE00");
console.log("f".repeat(4092) + "\uD83D\uDE00");
console.log("g".repeat(8191) + "\uD83D\uDE00");
console.log("after the long lines");
</script>'''
console = page('Console', '<p>%s</p>' % words, console_js)
pages = {k: v.encode() for k, v in {'cut': cut, 'half': half, 'title': title, 'console': console}.items()}
# the three bytes of half a pair, as they stand in a page that is no good UTF-8
pages['bytes'] = page('Half @@ end', '<p>%s</p>' % words).encode().replace(b'@@', b'\xed\xa0\xbd')
for name, data in pages.items():
    open('%s/src-%s.html' % (out, name), 'wb').write(data)
held = {'/' + k: base64.b64encode(v).decode() for k, v in pages.items()}
open(out + '/site.mjs', 'w').write('''import http from 'node:http';
const pages = %s;
http.createServer((req, res) => {
  const url = req.url.replace(/^http:\\/\\/[^/]+/, '');
  console.log(req.method + ' ' + url);
  const held = pages[url.split('?')[0]];
  if (held === undefined) return void res.writeHead(404).end('no');
  const body = Buffer.from(held, 'base64');
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-length': body.length });
  res.end(body);
}).listen(80, '0.0.0.0', () => console.log('listening'));
''' % json.dumps(held))
PY
python3 -I "${OUT}/make.py" "${OUT}" || { echo "BROKEN the pages were not made"; exit 3; }

# --- the checks

cat > "${OUT}/check.py" <<'PY'
import json, sys
FFFD = '\ufffd'

def say(ok, what, detail=''):
    print('%s\t%s\t%s' % ('P' if ok else 'F', what, '' if ok else detail.replace('\n', ' ').replace('\t', ' ')))

def read(path):
    try:
        return open(path, 'rb').read()
    except OSError:
        return b''

def answer(path):
    return json.loads(read(path).decode('utf-8'))

def strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for one in value.values():
            yield from strings(one)
    elif isinstance(value, list):
        for one in value:
            yield from strings(one)

def valid(path, what):
    """The answer is UTF-8 and JSON and no string of it has half a pair."""
    try:
        got = answer(path)
    except Exception as error:
        say(False, what + ': the answer is UTF-8 and JSON', repr(error))
        return None
    halves = [ascii(s[-60:]) for s in strings(got) if any('\ud800' <= c <= '\udfff' for c in s)]
    say(not halves, what + ': the answer is UTF-8 and JSON, with no half of a pair', str(halves[:3]))
    return got

def tail(text):
    if text is None:
        return 'null'
    return '%d bytes, ends %s' % (len(text.encode('utf-8', 'surrogatepass')), ascii(text[-40:]))

def cut(ans, stored, art_raw, art_dom, src_path, dom_path, limit, include, what):
    got = valid(ans, what)
    if got is None:
        return
    limit = int(limit)
    source = read(src_path)
    document = read(dom_path) if dom_path != '-' else None
    wanted, short = {}, False
    if 'raw' in include:
        wanted['raw_body'] = source
    if 'dom' in include:
        wanted['dom_html'] = document
    for field, whole in wanted.items():
        kept = whole[:limit].decode('utf-8', 'ignore')
        short = short or limit < len(whole)
        have = got.get(field)
        say(have == kept, '%s: %s is the longest run of whole characters within the limit' % (what, field),
            'limit %d, whole %d; expected %s; got %s' % (limit, len(whole), tail(kept), tail(have)))
    attempts = got.get('attempts') or [{}]
    flags = (got.get('truncated'), attempts[-1].get('truncated'))
    say(flags == (short, short), '%s: truncated is %s on the result and its attempt' % (what, str(short).lower()),
        'limit %d, source %d, document %s; got %s' % (limit, len(source), len(document) if document else '-', flags))
    extract = got.get('extract')
    said = 'max_body_bytes' if short else None
    say(extract is not None and extract.get('truncated') == said, '%s: extract.truncated is %s' % (what, said or 'null'),
        'got %s' % (json.dumps(extract.get('truncated')) if extract else 'no extract'))
    if FFFD.encode() not in source + (document or b''):
        bad = [ascii(s[-60:]) for s in strings(got) if FFFD in s]
        say(not bad, what + ': no replacement character anywhere in the answer', str(bad[:3]))
    kept_later = answer(stored) if read(stored) else {}
    different = [k for k in ('outcome', 'truncated', 'raw_body', 'dom_html', 'extract') if kept_later.get(k) != got.get(k)]
    say(not different, what + ': GET of the result says the same', 'differs in %s' % different)
    if 'raw' in include:
        stored_bytes = read(art_raw)
        text = source[:limit].decode('utf-8', 'ignore').encode()
        good = len(stored_bytes) <= limit and source.startswith(stored_bytes) and stored_bytes.startswith(text)
        say(good, what + ': the stored raw_body is the first part of the page, within the limit, and holds the text',
            'limit %d, stored %d, text %d, prefix of the source %s' % (limit, len(stored_bytes), len(text), source.startswith(stored_bytes)))
        if good and len(stored_bytes) != len(text):
            print('MEASURE %s: the stored raw_body ends in %d byte(s) of half a character\t\t' % (what, len(stored_bytes) - len(text)))
    if 'dom' in include:
        stored_bytes = read(art_dom)
        text = document[:limit].decode('utf-8', 'ignore').encode()
        say(stored_bytes == text, what + ': the stored dom_html is the same first part',
            'limit %d, expected %d bytes, stored %d' % (limit, len(text), len(stored_bytes)))

def half(ans, art_dom, engine, what):
    import re
    got = valid(ans, what)
    if got is None:
        return
    dom = got.get('dom_html') or ''
    found = re.search(r'<title>(.{0,40}?)</title>', dom, re.S)
    say(bool(found) and found.group(1) in ('Title ' + FFFD, 'Title '), what + ': the title with half a pair is in the document',
        ascii(found.group(1) if found else dom[:200]))
    say(any('title="attr %s"' % r in dom for r in (FFFD, '')), what + ': so is the attribute', ascii(dom[:500]))
    say(any(' text %s</p>' % r in dom for r in (FFFD, '')), what + ': so is the text node', ascii(dom[-900:]))
    say('END-OF-PAGE' in dom and dom.endswith('</html>'), what + ': the document goes on to its end', tail(dom))
    extract = got.get('extract') or {}
    say(extract.get('title') in ('Title ' + FFFD, 'Title ', 'Title'), what + ': extract.title', ascii(extract.get('title')))
    try:
        read(art_dom).decode('utf-8')
        say(read(art_dom) == dom.encode(), what + ': the stored dom_html is the returned one, and UTF-8',
            'stored %d, returned %d' % (len(read(art_dom)), len(dom.encode())))
    except UnicodeDecodeError as error:
        say(False, what + ': the stored dom_html is UTF-8', str(error))
    if engine == 'firefox':
        texts = [e.get('text') or '' for e in got.get('console') or []]
        for name, forms in (('the line that ends in half a pair', ('line ' + FFFD, 'line ')),
                            ('the line that begins with one', (FFFD + ' tail', ' tail')),
                            ('the line after them', ('after the halves',))):
            say(any(t in forms for t in texts), '%s: console has %s' % (what, name), ascii(texts[:6])[:600])

def title(ans, field, what):
    got = valid(ans, what)
    if got is None:
        return
    long = 'a' * 8191 + '\U0001F600' + 'zz'
    have = (got.get('extract') or {}).get('title')
    say(bool(have) and long.startswith(have) and len(have) >= 8000,
        what + ': extract.title is the title or its first whole characters', ascii((len(have), have[-20:]) if have else have))
    body = got.get(field) or ''
    say('<title>%s</title>' % long in body, what + ': %s has the whole title, the page being under every limit' % field, tail(body))
    if have:
        print('MEASURE %s: extract.title has %d characters of %d\t\t' % (what, len(have), len(long)))

def bytes_title(ans, field, what):
    got = valid(ans, what)
    if got is None:
        return
    have = (got.get('extract') or {}).get('title') or ''
    say(have.startswith('Half ') and have.endswith(' end') and FFFD in have,
        what + ': the title keeps its words around the bytes that are no character', ascii(have))
    say('</html>' in (got.get(field) or ''), what + ': %s is there to its end' % field, tail(got.get(field)))

def console(ans, what):
    got = valid(ans, what)
    if got is None:
        return
    texts = [e.get('text') or '' for e in got.get('console') or []]
    e, smile = '\u00e9', '\U0001F600'
    cases = [('x', 'exactly 4096 bytes is whole', 'x' * 4096),
             ('b', 'one byte more is cut', 'b' * 4096),
             ('c', '2-byte letter across byte 4096 is left out', 'c' * 4095),
             ('d', '2-byte letter ending at byte 4096 is kept', 'd' * 4094 + e),
             ('e', '4-byte sign across byte 4096 is left out', 'e' * 4093),
             ('f', '4-byte sign ending at byte 4096 is kept', 'f' * 4092 + smile),
             ('g', 'a pair across character 8192 leaves 4096 letters', 'g' * 4096)]
    for letter, name, wanted in cases:
        have = next((t for t in texts if t.startswith(letter * 100)), None)
        say(have == wanted, '%s: console, %s' % (what, name), 'expected %s; got %s' % (tail(wanted), tail(have)))
    say('after the long lines' in texts, what + ': console has the line after the long ones', '%d entries' % len(texts))

mode, args = sys.argv[1], sys.argv[2:]
if mode == 'offsets':
    data = read(args[0])
    print(len(data), data.find('\u00e9'.encode()), data.find('\u20ac'.encode()), data.find('\U0001F600'.encode()))
elif mode == 'fffd':
    print(read(args[0]).find(FFFD.encode()))
elif mode == 'inside':
    data, limit = read(args[0]), int(args[1])
    print('yes' if 0 < limit < len(data) and 0x80 <= data[limit] <= 0xBF else 'no')
elif mode == 'field':
    value = answer(args[0]).get(args[1])
    open(args[2], 'wb').write((value or '').encode('utf-8', 'surrogatepass'))
else:
    {'cut': cut, 'half': half, 'title': title, 'bytes': bytes_title, 'console': console}[mode](*args)
PY

tool() { python3 -I "${OUT}/check.py" "$@"; }
# judge <mode> <arguments>: the checker's lines become checks of the bench.
judge() {
    if ! tool "$@" > "${OUT}/judged" 2>&1; then
        fail "the try's own checker ran ($1)" "$(tail -n 8 "${OUT}/judged")"
        return 0
    fi
    local verdict what detail
    while IFS=$'\t' read -r verdict what detail; do
        case "${verdict}" in
        P) pass "${what}" ;;
        F) fail "${what}" "${detail} (the answer: $(basename "${ANS}"))" ;;
        *) note "${verdict}" ;;
        esac
    done < "${OUT}/judged"
}

# --- the sites

for letter in a b c d e f; do serve "try-${letter}.test" "${OUT}/site.mjs" || exit 3; done

# --- one visit

N=0 ANS='' STORED='' ART_RAW='' ART_DOM=''
artifact() { # <id> <file>
    : > "$2"
    [ -n "$1" ] || return 0
    curl --silent --fail --max-time 60 --output "$2" --header "Authorization: Bearer $(client)" "$(base)/v1/artifacts/$1" || : > "$2"
}
# visit <what> <site> <page> <level> <engine or ''> <include> [max_body_bytes]
visit() {
    local what="$1" site="$2" page="$3" level="$4" engine="$5" include="$6" limit="${7:-}" more
    N=$((N + 1))
    ANS="${OUT}/answer-${N}.json" STORED="${OUT}/stored-${N}.json" ART_RAW="${OUT}/raw-${N}.bin" ART_DOM="${OUT}/dom-${N}.bin"
    more="\"include\":${include},\"max_retries\":0"
    if [ -n "${engine}" ]; then more="${more},\"persona\":{\"engines\":[\"${engine}\"]}"; fi
    if [ -n "${limit}" ]; then more="${more},\"max_body_bytes\":${limit}"; fi
    CALL_LIMIT=240 fetch "http://${site}/${page}?n=${N}" "${level}" "${more}"
    printf '%s' "${BODY}" > "${ANS}"
    note "${what}${limit:+ (max_body_bytes ${limit})}: HTTP ${STATUS} after ${TOOK} s, answer-${N}.json"
    if [ "${STATUS}" != 200 ]; then
        fail "${what}: the fetch is answered" "HTTP ${STATUS} ${BODY}"
        return 1
    fi
    check "${what}: ok, 200, from the site" '.outcome == "ok" and .status == 200 and .cached == false'
    [ "${HELD}" = true ] || return 1
    equal "${what}: the site was asked for the page once" "$(served "${site}" | grep --count --line-regexp --fixed-strings "GET /${page}?n=${N}")" 1
    local id raw dom
    id="$(value .id)" raw="$(value '.artifacts.raw_body // empty')" dom="$(value '.artifacts.dom_html // empty')"
    call GET "/v1/results/${id}"
    printf '%s' "${BODY}" > "${STORED}"
    artifact "${raw}" "${ART_RAW}"
    artifact "${dom}" "${ART_DOM}"
    return 0
}

# --- part 1: the limit

SRC="${OUT}/src-cut.html"
# limit_of <name> <document>: the limit of a case, for that document.
limit_of() {
    local whole e euro smile
    read -r whole e euro smile <<< "$(tool offsets "$2")"
    case "$1" in
    over) echo $((whole + 1)) ;;   # the page is one byte under the limit
    exact) echo "${whole}" ;;
    under) echo $((whole - 1)) ;;  # the page is one byte over the limit
    e1) echo $((e + 1)) ;;
    euro1) echo $((euro + 1)) ;;
    euro2) echo $((euro + 2)) ;;
    smile1) echo $((smile + 1)) ;;
    smile2) echo $((smile + 2)) ;;
    smile3) echo $((smile + 3)) ;;
    smile4) echo $((smile + 4)) ;; # the whole emoji is the last that fits
    esac
}
# measure <tag> <site> <level> <engine> <include>: the page without a limit of
# the caller's: the ordinary case, and the document the cuts are counted in.
measure() {
    local tag="$1" what="$1 whole"
    DOC="${SRC}"
    visit "${what}" "$2" cut "$3" "$4" "$5" || return 1
    case "$5" in
    *'"dom"'*)
        DOC="${OUT}/whole-${tag// /-}.dom"
        tool field "${ANS}" dom_html "${DOC}"
        grep --quiet 'and that is all' "${DOC}" || { fail "${what}: the document has the page's words" "$(head -c 600 "${DOC}")"; return 1; }
        note "MEASURE ${what}: source $(stat -c %s "${SRC}") bytes, document $(stat -c %s "${DOC}") bytes"
        ;;
    esac
    local include
    include="$(kinds "$5")"
    judge cut "${ANS}" "${STORED}" "${ART_RAW}" "${ART_DOM}" "${SRC}" "$([ "${DOC}" = "${SRC}" ] && echo - || echo "${DOC}")" 100000000 "${include}" "${what}"
}
kinds() { local k=''; case "$1" in *'"raw"'*) k=raw ;; esac; case "$1" in *'"dom"'*) k="${k}+dom" ;; esac; echo "${k}"; }
# cuts <tag> <site> <level> <engine> <include> <case ...>: with DOC measured.
cuts() {
    local tag="$1" site="$2" level="$3" engine="$4" include="$5" one limit what dom
    shift 5
    for one in "$@"; do
        limit="$(limit_of "${one}" "${DOC}")"
        what="${tag} ${one}"
        case "${one}" in
        e1 | euro? | smile[123])
            if [ "$(tool inside "${DOC}" "${limit}")" != yes ]; then not_met "${what}: the limit falls inside a character"; continue; fi
            ;;
        esac
        visit "${what}" "${site}" cut "${level}" "${engine}" "${include}" "${limit}" || continue
        dom=-
        [ "${DOC}" = "${SRC}" ] || dom="${DOC}"
        judge cut "${ANS}" "${STORED}" "${ART_RAW}" "${ART_DOM}" "${SRC}" "${dom}" "${limit}" "$(kinds "${include}")" "${what}"
    done
}

DOC="${SRC}"
ALL="over exact under e1 euro1 euro2 smile1 smile2 smile3 smile4"
RAW='["raw","extract"]' DOM='["dom","extract"]' BOTH='["dom","raw","extract"]'

echo "==> the ordinary case at level 0 and in both browsers"
visit "L0 first" try-a.test cut 0 '' "${RAW}" || true
must check "level 0 reads the page" '.outcome == "ok" and (.raw_body | contains("that is all"))' "$(cat "${ANS}")"
for engine in chromium firefox; do
    visit "L2 ${engine} first" try-c.test cut 2 "${engine}" "${DOM}" || true
    must check "${engine} reads the page" ".outcome == \"ok\" and .persona.engine == \"${engine}\" and (.dom_html | contains(\"that is all\"))" "$(cat "${ANS}")"
done

echo "==> level 0"
if measure "L0" try-a.test 0 '' "${RAW}"; then cuts "L0" try-a.test 0 '' "${RAW}" ${ALL}; fi
echo "==> level 1"
if measure "L1" try-b.test 1 firefox "${RAW}"; then cuts "L1" try-b.test 1 firefox "${RAW}" ${ALL}; fi
for engine in chromium firefox; do
    echo "==> level 2, ${engine}: the document alone (Kage cuts it after the verdict)"
    if measure "L2 ${engine} dom" try-c.test 2 "${engine}" "${DOM}"; then
        cuts "L2 ${engine} dom" try-c.test 2 "${engine}" "${DOM}" over exact under e1 euro2 smile1 smile3 smile4
    fi
    echo "==> level 2, ${engine}: with the body as sent (the sidecar cuts)"
    if measure "L2 ${engine} dom+raw" try-c.test 2 "${engine}" "${BOTH}"; then
        cuts "L2 ${engine} dom+raw" try-c.test 2 "${engine}" "${BOTH}" exact under e1 euro1 smile2
    fi
done
for engine in chromium firefox; do
    echo "==> level 3, ${engine}"
    if measure "L3 ${engine} dom" try-d.test 3 "${engine}" "${DOM}"; then
        cuts "L3 ${engine} dom" try-d.test 3 "${engine}" "${DOM}" under smile2
    fi
    if measure "L3 ${engine} dom+raw" try-d.test 3 "${engine}" "${BOTH}"; then
        cuts "L3 ${engine} dom+raw" try-d.test 3 "${engine}" "${BOTH}" exact smile1
    fi
done

# --- part 2: half a character pair

echo "==> a script leaves half a pair in the title, the document and the console"
for level in 2 3; do
    for engine in chromium firefox; do
        what="half L${level} ${engine}"
        if visit "${what}" try-f.test half "${level}" "${engine}" '["dom","extract","console"]'; then
            judge half "${ANS}" "${ART_DOM}" "${engine}" "${what}"
        fi
    done
done

echo "==> and the limit inside what stands for the half"
for engine in chromium firefox; do
    for include in '["dom","extract"]' '["dom","raw","extract"]'; do
        what="half cut L2 ${engine} $(kinds "${include}")"
        visit "${what}, whole" try-f.test half 2 "${engine}" "${include}" || continue
        whole="${OUT}/whole-half-${engine}.dom"
        tool field "${ANS}" dom_html "${whole}"
        at="$(tool fffd "${whole}")"
        if [ "${at}" -lt 0 ]; then
            skip "${what}: the half left no replacement character to cut in"
            continue
        fi
        visit "${what}" try-f.test half 2 "${engine}" "${include}" $((at + 1)) || continue
        judge cut "${ANS}" "${STORED}" "${ART_RAW}" "${ART_DOM}" "${OUT}/src-half.html" "${whole}" $((at + 1)) "$(kinds "${include}")" "${what}"
    done
done

echo "==> a title of which the 8192nd character is half of a pair"
if visit "long title L0" try-e.test title 0 '' "${RAW}"; then judge title "${ANS}" raw_body "long title L0"; fi
for level in 2 3; do
    for engine in chromium firefox; do
        what="long title L${level} ${engine}"
        if visit "${what}" try-f.test title "${level}" "${engine}" "${DOM}"; then judge title "${ANS}" dom_html "${what}"; fi
    done
done

echo "==> the bytes of half a pair in the page itself"
if visit "bytes L0" try-e.test bytes 0 '' "${RAW}"; then judge bytes "${ANS}" raw_body "bytes L0"; fi
for engine in chromium firefox; do
    if visit "bytes L2 ${engine}" try-f.test bytes 2 "${engine}" "${DOM}"; then judge bytes "${ANS}" dom_html "bytes L2 ${engine}"; fi
done

echo "==> console lines at the 4096 bytes (Firefox: Chrome's console has no page's calls)"
for level in 2 3; do
    if visit "console L${level}" try-f.test console "${level}" firefox '["dom","console"]'; then judge console "${ANS}" "console L${level}"; fi
done

if [ "${_failed}" -gt 0 ]; then
    for service in kage browser-chromium browser-firefox; do
        echo "==> the last lines of ${service}"
        klog "${service}" | tail -n 40 | cut -c 1-400
    done
fi
finish
