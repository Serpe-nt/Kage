#!/usr/bin/env bash
# try: bodies one byte below, at and above the limit (the operator's and the request's), characters across the cut, levels 0, 1, 2
# limit: 40m
#
# The operator's http.max_body_bytes is shortened from 10 MB to 4096: the
# boundary is the same arithmetic at any size, and pages of 4 kB can be told
# apart byte by byte. The request's own limit in the cases below is 2000 or
# 2001. Every expected text is the first bytes of what the site sent, to the
# last whole character (spec §9).
set -uo pipefail
source "${QA3}/lib.sh"

LIMIT=4096
ASKED=2000
work="$(mktemp --directory)"
trap 'rm -rf "${work}"' EXIT

# --- the pages and what is wanted of them ----------------------------------
#
# For each case: <name>.page (what the responder is told), <name>.wire (the
# decoded bytes of the body), <name>.want (the text that may come back), and
# a line in `cases`: name, set, request limit (- none), truncated, charset.
cat > "${work}/make.py" << 'PY'
import base64, codecs, gzip, json, sys

work, limit, asked = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
table = []


def words(n):
    """Exactly n ASCII characters of words that can be told apart."""
    out, i = [], 0
    size = 0
    while size < n:
        w = f"w{i:04d} "
        out.append(w)
        size += len(w)
        i += 1
    return "".join(out)[:n]


def document(total, codec, label, put=(), bom=b""):
    """A page of `total` bytes; `put` is (byte offset, character) pairs."""
    unit = 2 if codec == "utf-16-le" else 1
    head = f'<!DOCTYPE html><html><head><meta charset="{label}"><title>Limit</title></head><body><article><p>'
    tail = "</p></article></body></html>"
    text = head
    size = lambda s: len(bom) + len(s.encode(codec))
    for at, ch in sorted(put):
        gap = at - size(text)
        assert gap >= 0 and gap % unit == 0, (at, gap)
        text += words(gap // unit) + ch
    gap = total - size(text) - len(tail.encode(codec))
    assert gap >= 0 and gap % unit == 0, (total, gap)
    text += words(gap // unit) + tail
    wire = bom + text.encode(codec)
    assert len(wire) == total, (len(wire), total)
    return wire


def plain(total):
    lines = ""
    i = 0
    while len(lines) < total:
        lines += f"item {i:04d} apples pears plums\n"
        i += 1
    return lines[:total].encode()


def case(name, kind, wire, request="-", codec="utf-8", label="utf-8", headers=None, packed=False):
    cut_at = min(limit, limit if request == "-" else int(request))
    cut = len(wire) > cut_at
    reader = codecs.getincrementaldecoder("utf-16" if codec == "utf-16-le" else codec)()
    want = reader.decode(wire[:cut_at], final=not cut)
    head = {"content-type": f"text/html; charset={label}"}
    head.update(headers or {})
    body = wire
    if packed:
        body = gzip.compress(wire, mtime=0)
        head["content-encoding"] = "gzip"
        assert len(body) < cut_at, "the transfer must be shorter than the limit"
    spec = {"path": f"/{name}", "status": 200, "headers": head, "base64": True, "body": base64.b64encode(body).decode()}
    open(f"{work}/{name}.page", "w").write(json.dumps(spec))
    open(f"{work}/{name}.wire", "wb").write(wire)
    open(f"{work}/{name}.want", "wb").write(want.encode())
    table.append(f"{name} {kind} {request} {'true' if cut else 'false'} {label}")


L, R = limit, asked
beyond = L + 300
# the operator's limit, no limit of the request
case("o-below", "utf8", document(L - 1, "utf-8", "utf-8"))
case("o-at", "utf8", document(L, "utf-8", "utf-8"))
case("o-above", "utf8", document(L + 1, "utf-8", "utf-8"))
case("o-e-split", "utf8", document(beyond, "utf-8", "utf-8", [(L - 1, "é")]))
case("o-e-fits", "utf8", document(beyond, "utf-8", "utf-8", [(L - 2, "é")]))
case("o-euro-1of3", "utf8", document(beyond, "utf-8", "utf-8", [(L - 1, "€")]))
case("o-euro-2of3", "utf8", document(beyond, "utf-8", "utf-8", [(L - 2, "€")]))
case("o-euro-fits", "utf8", document(beyond, "utf-8", "utf-8", [(L - 3, "€")]))
case("o-face-1of4", "utf8", document(beyond, "utf-8", "utf-8", [(L - 1, "😀")]))
case("o-face-3of4", "utf8", document(beyond, "utf-8", "utf-8", [(L - 3, "😀")]))
case("o-face-fits", "utf8", document(beyond, "utf-8", "utf-8", [(L - 4, "😀")]))
# the request's limit, the page within the operator's
case("r-below", "req", document(R - 1, "utf-8", "utf-8"), request=R)
case("r-at", "req", document(R, "utf-8", "utf-8"), request=R)
case("r-above", "req", document(R + 1, "utf-8", "utf-8"), request=R)
case("r-face-2of4", "req", document(R + 500, "utf-8", "utf-8", [(R - 2, "😀")]), request=R)
case("r-euro-fits", "req", document(R + 500, "utf-8", "utf-8", [(R - 3, "€")]), request=R)
# a request that asks for more than the operator allows
case("r-more", "req", document(L + 1, "utf-8", "utf-8"), request=100000000)
# the limit counts the decoded body
case("gz-at", "utf8", document(L, "utf-8", "utf-8"), packed=True)
case("gz-above", "utf8", document(L + 700, "utf-8", "utf-8"), packed=True)
# other encodings
W = dict(codec="cp1252", label="windows-1252")
case("w-far", "other", document(beyond, "cp1252", "windows-1252", [(1000, "é")]), **W)
case("w-last-byte", "other", document(beyond, "cp1252", "windows-1252", [(L - 1, "é")]), **W)
case("w-third-last", "other", document(beyond, "cp1252", "windows-1252", [(L - 3, "é")]), **W)
case("w-asked-last", "other", document(R + 500, "cp1252", "windows-1252", [(R - 1, "é")]), request=R, **W)
S = dict(codec="shift_jis", label="shift_jis")
case("sj-split", "other", document(beyond, "shift_jis", "shift_jis", [(1000, "い"), (L - 1, "あ")]), **S)
case("sj-fits", "other", document(beyond, "shift_jis", "shift_jis", [(1000, "い"), (L - 2, "あ")]), **S)
case("sj-only-at-end", "other", document(beyond, "shift_jis", "shift_jis", [(L - 2, "あ")]), **S)
U = dict(codec="utf-16-le", label="utf-16le")
bom = b"\xff\xfe"
case("u16-pair-split", "other", document(beyond, "utf-16-le", "utf-16le", [(L - 2, "😀")], bom=bom), **U)
case("u16-odd", "other", document(R + 500, "utf-16-le", "utf-16le", bom=bom), request=R + 1, **U)
# files a browser saves
F = dict(headers={"content-type": "text/plain; charset=utf-8", "content-disposition": 'attachment; filename="list.txt"'})
case("dl-below", "file", plain(L - 1), **F)
case("dl-at", "file", plain(L), **F)
case("dl-above", "file", plain(L + 1), **F)
case("dl-euro-split", "file", plain(L - 1) + "€".encode() + plain(200), **F)
case("dl-asked", "file", plain(R + 1), request=R, **F)
# the cache
case("c-at", "cache", document(L, "utf-8", "utf-8"))
case("c-above", "cache", document(L + 1, "utf-8", "utf-8"))
case("c-asked-cut", "cache", document(R, "utf-8", "utf-8"), request=R - 1)
case("c-asked-fits", "cache", document(R, "utf-8", "utf-8"), request=R)
case("c-asked-then-less", "cache", document(R, "utf-8", "utf-8"), request=R - 1)
# refused values
case("x-zero", "refused", document(R, "utf-8", "utf-8"))
case("x-huge", "refused", document(R, "utf-8", "utf-8"))

open(f"{work}/cases", "w").write("\n".join(table) + "\n")
PY

# What an answer says, in one line. raw, dom: "same", "-" (not looked at),
# "none", or how they differ.
cat > "${work}/say.py" << 'PY'
import json, sys

answer, want_file, look = sys.argv[1], sys.argv[2], sys.argv[3].split(",")
want = open(want_file, "rb").read().decode()
try:
    a = json.load(open(answer, encoding="utf-8"))
except Exception:
    print("no JSON")
    sys.exit()


def body(key):
    got = a.get(key)
    if got is None:
        return "none"
    if got == want:
        return "same"
    return f"differs(chars {len(got)} want {len(want)}; ends {ascii(got[-8:])} want {ascii(want[-8:])}; U+FFFD {got.count(chr(0xfffd))})"


def flag(v):
    return "true" if v is True else "false" if v is False else str(v)


attempts = a.get("attempts") or []
out = [str(a.get("outcome")), "truncated=" + flag(a.get("truncated")),
       "attempt=" + (flag(attempts[-1].get("truncated")) if attempts else "-")]
if "raw" in look:
    out.append("raw=" + body("raw_body"))
if "dom" in look:
    out.append("dom=" + body("dom_html"))
if "extract" in look:
    e = a.get("extract")
    if e is None:
        out.append("extract=none")
    else:
        out.append("extract=" + str(e.get("truncated")))
        if "\ufffd" in e.get("text", ""):
            out.append("extract-holds-U+FFFD")
if "file" in look:
    out.append("reason=" + str(a.get("reason")))
    out.append("file=" + str((a.get("download") or {}).get("file_name")))
if "cached" in look:
    out.append("cached=" + flag(a.get("cached")))
print(" ".join(out))
PY

python3 "${work}/make.py" "${work}" "${LIMIT}" "${ASKED}" || { echo "BROKEN the pages could not be made"; exit 3; }

up "KAGE__HTTP__MAX_BODY_BYTES=${LIMIT}" || exit 3

# A case is read by name; its page is programmed once.
declare -A REQUEST CUT
while read -r name _ request cut _ <&3; do
    REQUEST["${name}"]="${request}" CUT["${name}"]="${cut}"
    page "$(cat "${work}/${name}.page")" < /dev/null || exit 3
done 3< "${work}/cases"
names_of() { awk -v kind="$1" '$2 == kind { print $1 }' "${work}/cases"; }

# ask <case> <tag> <level> <include json> [more members]: one fetch. The URL is
# the case's with the tag; leaves STATUS and BODY, and BODY in ${work}/answer.
ask() {
    local name="$1" tag="$2" level="$3" include="$4" more="${5:-}" limit=''
    if [ "${REQUEST[${name}]}" != - ]; then limit="\"max_body_bytes\":${REQUEST[${name}]}"; fi
    fetch "${PAGES}/${name}?t=${tag}" "${level}" "\"max_retries\":0,\"include\":${include}${limit:+,${limit}}${more:+,${more}}"
    if [ "${STATUS}" = 202 ]; then
        local id
        id="$(value .id)"
        _over() { call GET "/v1/results/${id}"; [ "${STATUS}" = 200 ]; }
        until_true 300 "request of ${name} ended" _over
    fi
    printf '%s' "${BODY}" > "${work}/answer"
}
say() { python3 "${work}/say.py" "${work}/answer" "${work}/$1.want" "$2"; }
visits() { asked "/$1?t=$2"; }

# The levels: tag, level, the members that choose who reads.
TAGS="l0 l1 l2c l2f"
declare -A LEVEL=([l0]=0 [l1]=1 [l2c]=2 [l2f]=2)
declare -A WHO
WHO[l0]=''
WHO[l1]=''
WHO[l2c]='"persona":{"engines":["chromium"]}'
WHO[l2f]='"persona":{"engines":["firefox"]}'

# one <case> <tag> <include> <what to look at>: the answer against the case.
one() {
    local name="$1" tag="$2" include="$3" look="$4" cut extract want got
    cut="${CUT[${name}]}"
    extract=None
    if [ "${cut}" = true ]; then extract=max_body_bytes; fi
    ask "${name}" "${tag}" "${LEVEL[${tag}]}" "${include}" "${WHO[${tag}]}"
    got="$(say "${name}" "${look}")"
    want="ok truncated=${cut} attempt=${cut}"
    case ",${look}," in *,raw,*) want="${want} raw=same" ;; esac
    case ",${look}," in *,dom,*) want="${want} dom=same" ;; esac
    case ",${look}," in *,extract,*) want="${want} extract=${extract}" ;; esac
    case ",${look}," in *,file,*) want="${want} reason=download file=list.txt" ;; esac
    if [ "${STATUS}" != 200 ]; then got="HTTP ${STATUS} ${BODY:0:300}"; fi
    equal "${tag} ${name} ${include}" "${got} visits=$(visits "${name}" "${tag}")" "${want} visits=1"
}

# stored <case> <tag>: the last answer once more from the database, and its
# stored bodies, each a first part of what the site sent.
stored() {
    local name="$1" tag="$2" id kind reference want got size whole
    id="$(value .id)"
    want="$(jq --compact-output '[.truncated, .attempts[-1].truncated, .raw_body, .dom_html]' "${work}/answer" 2> /dev/null)"
    call GET "/v1/results/${id}"
    got="$(value '[.truncated, .attempts[-1].truncated, .raw_body, .dom_html] | tojson')"
    equal "${tag} ${name} the stored result says and holds what the answer did" \
        "$([ "${got}" = "${want}" ] && echo same || echo "differs ${#got}/${#want}")" same
    whole="$(wc -c < "${work}/${name}.wire")"
    local bound="${LIMIT}"
    if [ "${REQUEST[${name}]}" != - ] && [ "${REQUEST[${name}]}" -lt "${bound}" ]; then bound="${REQUEST[${name}]}"; fi
    for kind in raw_body dom_html; do
        reference="$(jq --raw-output ".artifacts.${kind} // empty" "${work}/answer" 2> /dev/null)"
        if [ -z "${reference}" ]; then
            if [ "${kind}" = raw_body ]; then fail "${tag} ${name} there is a stored raw_body" "no artifact in the answer"; fi
            continue
        fi
        curl --silent --max-time 30 --header "Authorization: Bearer $(client)" --output "${work}/artifact" \
            "$(base)/v1/artifacts/${reference}"
        size="$(wc -c < "${work}/artifact")"
        if [ "${CUT[${name}]}" = true ]; then
            got="no"
            if [ "${size}" -le "${bound}" ] && [ "${size}" -ge $((bound - 3)) ] && cmp --silent --bytes="${size}" "${work}/artifact" "${work}/${name}.wire"; then got=yes; fi
            equal "${tag} ${name} the stored ${kind} is the first part, at most the limit (${size} of ${whole} bytes)" "${got}" yes
        else
            got="no"
            if cmp --silent "${work}/artifact" "${work}/${name}.wire"; then got=yes; fi
            equal "${tag} ${name} the stored ${kind} is the whole body (${size} of ${whole} bytes)" "${got}" yes
        fi
    done
}

# --- UTF-8 and the request's limit, raw (and dom at level 2) ----------------
for tag in ${TAGS}; do
    include='["raw","extract"]' look=raw,extract
    if [ "${LEVEL[${tag}]}" = 2 ]; then include='["raw","dom","extract"]' look=raw,dom,extract; fi
    for name in $(names_of utf8) $(names_of req); do
        one "${name}" "${tag}" "${include}" "${look}"
        case "${name}" in
        o-at | o-euro-1of3 | o-face-3of4 | r-face-2of4 | gz-above) stored "${name}" "${tag}" ;;
        esac
    done
done

# --- level 2 without raw: the document is read further and then cut ---------
for tag in l2c-dom l2f-dom; do
    LEVEL[${tag}]=2 WHO[${tag}]="${WHO[${tag%-dom}]}"
    for name in o-at o-above o-face-3of4 $(names_of req); do
        one "${name}" "${tag}" '["dom","extract"]' dom,extract
    done
done

# --- other encodings: raw ---------------------------------------------------
for tag in ${TAGS}; do
    include='["raw","extract"]' look=raw,extract
    # The document a browser serializes is UTF-8 and has another length.
    if [ "${LEVEL[${tag}]}" = 2 ]; then include='["raw"]' look=raw; fi
    for name in $(names_of other); do
        one "${name}" "${tag}" "${include}" "${look}"
    done
done

# --- files a browser saves ---------------------------------------------------
for tag in l2c l2f; do
    for name in $(names_of file); do
        one "${name}" "${tag}" '["raw"]' raw,file
    done
done

# --- the cache ----------------------------------------------------------------
# twice <case> <tag> <cached the second time> <visits after>
twice() {
    local name="$1" tag="$2" second="$3" after="$4" include='["raw","extract"]' cut got
    cut="${CUT[${name}]}"
    ask "${name}" "${tag}" "${LEVEL[${tag}]}" "${include}" "\"cache_ttl_s\":600${WHO[${tag}]:+,${WHO[${tag}]}}"
    got="$(say "${name}" raw,cached)"
    equal "${tag} ${name} the first ask is a visit" "${got} visits=$(visits "${name}" "${tag}")" \
        "ok truncated=${cut} attempt=${cut} raw=same cached=false visits=1"
    ask "${name}" "${tag}" "${LEVEL[${tag}]}" "${include}" "\"cache_ttl_s\":600${WHO[${tag}]:+,${WHO[${tag}]}}"
    got="$(say "${name}" raw,cached)"
    local attempt="${cut}"
    if [ "${second}" = true ]; then attempt=-; fi
    equal "${tag} ${name} asked again" "${got} visits=$(visits "${name}" "${tag}")" \
        "ok truncated=${cut} attempt=${attempt} raw=same cached=${second} visits=${after}"
}
for tag in ${TAGS}; do
    twice c-at "${tag}" true 1
    twice c-above "${tag}" false 2
    twice c-asked-cut "${tag}" false 2
    twice c-asked-fits "${tag}" true 1
    # The same URL, one byte less than the page that is now kept: not the whole
    # page. (c-asked-then-less.want is that page's first ASKED - 1 bytes.)
    fetch "${PAGES}/c-asked-fits?t=${tag}" "${LEVEL[${tag}]}" \
        "\"max_retries\":0,\"include\":[\"raw\",\"extract\"],\"cache_ttl_s\":600,\"max_body_bytes\":$((ASKED - 1))${WHO[${tag}]:+,${WHO[${tag}]}}"
    printf '%s' "${BODY}" > "${work}/answer"
    equal "${tag} a smaller limit is not answered with the whole page that is kept" \
        "$(say c-asked-then-less raw,cached) visits=$(visits c-asked-fits "${tag}")" \
        "ok truncated=true attempt=true raw=same cached=false visits=2"
done

# --- values outside what a request may ask -------------------------------------
for pair in x-zero:0 x-huge:100000001; do
    name="${pair%:*}"
    fetch "${PAGES}/${name}?t=l0" 0 "\"max_body_bytes\":${pair#*:}"
    equal "max_body_bytes ${pair#*:} is refused and the site is not asked" \
        "$(case "${STATUS}" in 400 | 422) echo refused ;; *) echo "HTTP ${STATUS} ${BODY:0:300}" ;; esac) visits=$(visits "${name}" l0)" \
        "refused visits=0"
done

finish
