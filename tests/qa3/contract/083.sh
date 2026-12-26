#!/usr/bin/env bash
# try: a 302 and a script lead from one site to another's consent dialog; reject and accept both ways round
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

# The promise (spec 10.4, 17; F313, D56): a consent dialog is answered as the policy of the site that
# SHOWS it says, whatever site was asked for, a client redirect included, and behavior.consent says so.
#
# The middle is met when the browser really went to the second site: the site's own log has the second
# page asked and, for a redirect by script, the first page saying beforehand that it had loaded.

dumped() {
    if [ -e "${OUT}/.failed" ] || [ "${_unmet}" -gt 0 ]; then
        echo "==> what the sites were asked"
        pages_seen | jq --compact-output '.[] | [.at, .from, .method, .host, .url]' | tail -n 80 | cut -c 1-300
        echo "==> Kage: warnings and errors"
        klog kage | grep -E '"level":"(WARN|ERROR)"' | tail -n 30 | cut -c 1-600
        for one in browser-chromium browser-firefox; do
            echo "==> ${one}: consent, warnings, errors"
            klog "${one}" | grep -E 'consent|WARN|ERROR|"level":"(warn|error)"|"level":(40|50)' | tail -n 30 | cut -c 1-600
        done
    fi
}
up || exit 3
trap dumped EXIT

add_rules <<'Y' > /dev/null
  page-a.test: { consent: accept }
  page-b.test: { consent: reject }
  page-c.test: { consent: accept }
  page-d.test: { consent: reject }
  page-e.test: { consent: accept }
  other.qa.test: { consent: accept }
  qa.kage.test: { consent: leave }
Y
# setting_of <host> <answer>: the rule is in force, or the try means nothing.
setting_of() {
    call GET "/v1/policies/domains/$1"
    must check "the policy of $1 says consent $2" ".policy.consent == \"$2\""
}
setting_of page-a.test accept
setting_of page-b.test reject
setting_of page-c.test accept
setting_of page-d.test reject
setting_of page-e.test accept
setting_of page-f.test reject
setting_of other.qa.test accept
setting_of qa.kage.test leave

WORDS='<p>This is a page that a person reads at leisure. It has a few plain sentences about a garden in spring, where the first flowers open and the birds come back.</p>
<p>The paths are swept in the morning, the benches are painted green, and a small pond reflects the sky for those who sit beside it for a while.</p>
<p>Visitors usually stay for an hour, walk once around the beds, and leave by the gate near the old oak tree when the afternoon grows cool.</p>'

# dialog_page <part>: a page with a OneTrust banner whose buttons tell the site.
dialog_page() {
    cat <<HTML
<!doctype html><meta charset="utf-8"><title>Garden $1</title>
<h1 id="arrived">The garden</h1>${WORDS}
<div id="onetrust-consent-sdk">
 <div id="onetrust-banner-sdk" style="position:fixed;left:0;right:0;bottom:0;background:#eee;padding:16px">
  <p>We use cookies to remember your visit.</p>
  <button id="onetrust-reject-all-handler" style="width:220px;height:48px;margin:8px">Reject All</button>
  <button id="onetrust-accept-btn-handler" style="width:220px;height:48px;margin:8px">Accept All Cookies</button>
 </div>
</div>
<script>
[['onetrust-reject-all-handler', 'reject'], ['onetrust-accept-btn-handler', 'accept']].forEach(function (pair) {
  document.getElementById(pair[0]).addEventListener('click', function (event) {
    fetch('/said/$1/' + pair[1] + '?trusted=' + event.isTrusted, { keepalive: true });
    document.getElementById('onetrust-consent-sdk').remove();
    var said = document.createElement('p');
    said.id = 'said';
    said.textContent = 'said-' + pair[1];
    document.body.prepend(said);
  });
});
</script>
HTML
}
# leading_page <part> <address>: loads, says so, and goes on by script.
leading_page() {
    cat <<HTML
<!doctype html><meta charset="utf-8"><title>Gate $1</title>
<h1>The gate</h1>${WORDS}
<script>
addEventListener('load', function () {
  fetch('/loaded/$1', { keepalive: true });
  setTimeout(function () { location.replace('$2'); }, 700);
});
</script>
HTML
}
# program <host> <path> <html>
program() { page "$(jq --null-input --compact-output --arg host "$1" --arg path "$2" --arg body "$3" '{host: $host, path: $path, body: $body}')" || exit 3; }

# seen <host> <path>: how often the site was asked for it.
seen() { pages_seen | jq --arg host "$1" --arg path "$2" '[.[] | select(.host == $host and (.url | split("?")[0]) == $path)] | length'; }
# said <part>: every press the sites were told of, as "host url".
said() { pages_seen | jq --raw-output --arg start "/said/$1/" '[.[] | select(.url | startswith($start)) | "\(.host) \(.url)"] | join(", ")'; }
brief() { jq --compact-output 'del(.dom_html, .headers, .console)' <<< "${BODY}" 2> /dev/null | head -c 2500; }

# visit <part> <direct|status|script> <engine> <asked host> <showing host> <answer of the showing host>
visit() {
    local part="$1" kind="$2" engine="$3" asked="$4" shows="$5" answer="$6"
    local first="http://${4}:8091/${1}/a" second="http://${5}:8091/${1}/b" url more='' other=accept rid report
    if [ "${answer}" = accept ]; then other=reject; fi
    echo "==> ${part}: ${kind}, ${engine}: ask ${asked}, the dialog is of ${shows} (${answer})"
    program "${shows}" "/${part}/b" "$(dialog_page "${part}")"
    url="${first}"
    case "${kind}" in
    direct) url="${second}" ;;
    status) page "$(jq --null-input --compact-output --arg host "${asked}" --arg path "/${part}/a" --arg to "${second}" \
        '{host: $host, path: $path, status: 302, headers: {location: $to}, body: ""}')" || exit 3 ;;
    script)
        program "${asked}" "/${part}/a" "$(leading_page "${part}" "${second}")"
        more=',"wait":{"selector":"#arrived"}'
        ;;
    esac
    CALL_LIMIT=230 call POST /v1/fetch "{\"url\":\"${url}\",\"level\":3,\"persona\":{\"engines\":[\"${engine}\"]},\"include\":[\"dom\"],\"timeout_ms\":90000,\"max_retries\":0${more}}"
    if [ "${STATUS}" = 202 ]; then
        rid="$(value .id)"
        note "carried on as a job after ${TOOK} s"
        job_end "$(value .job_id)" 240
        call GET "/v1/results/${rid}"
    fi
    note "HTTP ${STATUS} after ${TOOK} s: $(value '"\(.outcome) \(.reason) \(.final_url) \(.behavior.consent)"')"

    if [ "${kind}" != direct ]; then
        if [ "$(seen "${shows}" "/${part}/b")" = 0 ]; then
            if [ "${kind}" = script ] && [ "${STATUS}" = 200 ]; then
                not_met "${part}: the script never led the browser to ${shows}: $(brief)"
            else
                fail "${part}: the redirect led to the second page" "HTTP ${STATUS} $(brief)"
            fi
            return
        fi
        equal "${part}: the first page was asked once" "$(seen "${asked}" "/${part}/a")" 1
    fi
    if [ "${kind}" = script ]; then
        equal "${part}: the first page had loaded before the second was asked" \
            "$(pages_seen | jq --arg l "/loaded/${part}" --arg b "/${part}/b" '[.[].url] | (index($l)) as $i | (index($b)) as $j | $i != null and $j != null and $i < $j')" true
    fi
    if [ "${STATUS}" != 200 ] || [ "$(value .outcome)" != ok ]; then
        fail "${part}: the visit ended well" "HTTP ${STATUS} $(brief)"
        return
    fi
    equal "${part}: the visit ended at the second page" "$(value .final_url)" "${second}"
    equal "${part}: the second page was asked once" "$(seen "${shows}" "/${part}/b")" 1
    check "${part}: the report says answered ${answer}, asked ${answer}, on the first layer" \
        ".behavior.consent == {outcome: \"answered\", platform: \"onetrust\", asked: \"${answer}\", answered: \"${answer}\", layer: 1}" \
        "$(jq --compact-output '{outcome, reason, behavior, attempts}' <<< "${BODY}")"
    equal "${part}: the captured page has said-${answer} and not said-${other}" \
        "$(value "(.dom_html // \"\") | [contains(\">said-${answer}<\"), contains(\">said-${other}<\")] | join(\" \")")" "true false"
    equal "${part}: the captured page has no banner left" \
        "$(value '(.dom_html // "") | [length > 0, contains("id=\"onetrust-banner-sdk\"")] | join(" ")')" "true false"
    for _ in $(seq 1 10); do
        if [ -n "$(said "${part}")" ]; then break; fi
        sleep 1
    done
    equal "${part}: ${shows} was told ${answer} once, by a trusted press, and nobody anything else" \
        "$(said "${part}")" "${shows} /said/${part}/${answer}?trusted=true"
    equal "${part}: the press came from the exit that read the page" \
        "$(pages_seen | jq --raw-output --arg b "/${part}/b" --arg said "/said/${part}/" \
            '([.[] | select(.url == $b) | .from] | first) as $from | [.[] | select(.url | startswith($said)) | .from == $from] | (length > 0 and all)')" true
    rid="$(value .id)"
    report="$(value '.behavior.consent | tojson')"
    call GET "/v1/results/${rid}"
    equal "${part}: the stored result says the same" "$(value '.behavior.consent | tojson')" "${report}"
}

echo "==> the ordinary case, no redirect"
visit o1 direct chromium page-b.test page-b.test reject
must equal "the stack reads a dialog page on chromium" "$(value .outcome)" ok
visit o2 direct firefox page-a.test page-a.test accept
must equal "the stack reads a dialog page on firefox" "$(value .outcome)" ok

visit c1 status chromium page-a.test page-b.test reject
visit c2 status chromium page-d.test page-c.test accept
visit f1 status firefox page-c.test page-d.test reject
visit f2 status firefox page-b.test page-a.test accept

visit c3 script chromium page-e.test page-f.test reject
visit c4 script chromium page-f.test page-e.test accept
visit f3 script firefox page-a.test page-f.test reject
visit f4 script firefox page-b.test other.qa.test accept

echo "==> the asked site leaves its dialogs; the one that shows does not"
visit l1 status chromium qa.kage.test page-d.test reject
finish
