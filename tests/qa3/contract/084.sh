#!/usr/bin/env bash
# try: a consent answer that does something (nothing, second layer, second dialog, reload, tab, download, late dialog)
# limit: 35m
set -uo pipefail
source "${QA3}/lib.sh"

# The promises (spec 10.4 "Consent dialog", 10.2 on downloads, 16.5 behavior.consent; consent-dialogs.yaml):
#   answered: the control was clicked and the dialog went away, or the page went on to another document;
#   still_shown: the dialog still shows after the press, and is not pressed again;
#   "until it has acted on one" dialog; a tab the click opens is looked at and left, the page is captured;
#   where the answer starts a download the page stays; a dialog that shows late is answered between turns.
#
# The middle of each part is met by the site's own word: the dialog's script tells the site of every press
# ("/said/<run>/<button>?trusted=..") and of what it did then; the tab, the file and the second copy of a
# page are requests the site counts.
#
# The sidecar's parity suite has a reload, a tab, a download and a late dialog, in one process with a browser.
# Here: the same through the API (report, stored result, attempts, the site's count), with a dialog that stays
# on after a tab or a download, a reload whose site forgot the answer, and what that suite does not have.

dumped() {
    if [ -e "${OUT}/.failed" ] || [ "${_unmet}" -gt 0 ]; then
        echo "==> Kage: warnings and errors"
        klog kage | grep -E '"level":"(WARN|ERROR)"' | tail -n 30 | cut -c 1-600
        for one in browser-chromium browser-firefox; do
            echo "==> ${one}: consent, warnings, errors"
            klog "${one}" | grep -E 'consent|"level":"(warn|error)"|"level":(40|50)' | tail -n 30 | cut -c 1-600
        done
    fi
}
up || exit 3
trap dumped EXIT

call POST /v1/admin/policies/reload '' "$(admin)"
must check "consent recognisers are in force" '.consent_platforms >= 1'
for host in page-a.test page-b.test page-c.test page-d.test page-e.test page-f.test qa.kage.test other.qa.test; do
    call GET "/v1/policies/domains/${host}"
    must check "the policy of ${host} says consent reject" '.policy.consent == "reject"'
done

WORDS="$(for i in $(seq 1 90); do
    echo "<p>Paragraph ${i}. The paths of the garden are swept in the morning, the benches are painted green, and a small pond reflects the sky for those who sit beside it for a while.</p>"
done)"

BUTTON='type="button" style="width:220px;height:48px;margin:8px"'
BOX='style="position:fixed;left:0;right:0;bottom:0;background:#eee;padding:16px"'

# the_dialog <suffix of what the buttons say>: a OneTrust banner.
the_dialog() {
    echo "<div id=\"onetrust-consent-sdk\"><div id=\"onetrust-banner-sdk\" ${BOX}><p>We use cookies to remember your visit.</p>"
    echo "<button ${BUTTON} id=\"onetrust-reject-all-handler\" data-say=\"reject$1\">Reject All</button>"
    echo "<button ${BUTTON} id=\"onetrust-accept-btn-handler\" data-say=\"accept$1\">Accept All Cookies</button></div></div>"
}

# the_page <run> <copy> <dialog html> <script>: the script may define
# act(), which runs on the press of the first refusal.
the_page() {
    cat <<HTML
<!doctype html><meta charset="utf-8"><title>Garden</title>
<h1>The garden</h1><p id="which">copy-$2-$1</p>
${WORDS}
$3
<script>
function say(what, event) {
  navigator.sendBeacon('/said/$1/' + what + '?trusted=' + (event ? event.isTrusted : 'page'));
}
function act() {}
function gone() { document.getElementById('onetrust-consent-sdk').remove(); }
$4
document.addEventListener('click', function (event) {
  var what = event.target.getAttribute && event.target.getAttribute('data-say');
  if (!what) { return; }
  say(what, event);
  if (what === 'reject') { act(); }
});
</script>
HTML
}

# program <path> <html>
program() { page "$(jq --null-input --compact-output --arg path "$1" --arg body "$2" '{path: $path, body: $body}')" || exit 3; }

# build <part> <run> <path>: programs the site for a part.
build() {
    local part="$1" run="$2" path="$3" dialog script='' second
    dialog="$(the_dialog '')"
    case "${part}" in
    plain) script='function act() { gone(); }' ;;
    nothing) ;;
    layer)
        second="<p>Are you sure? Some things will be missing.</p><button ${BUTTON} id=\"onetrust-reject-all-handler\" data-say=\"reject2\">Reject All</button><button ${BUTTON} id=\"onetrust-accept-btn-handler\" data-say=\"accept2\">Accept All Cookies</button>"
        script="function act() { document.getElementById('onetrust-banner-sdk').innerHTML = '${second}'; say('layer-two'); }"
        ;;
    replaced)
        second="<div id=\"didomi-popup\" ${BOX}><p>One more thing about cookies.</p><button ${BUTTON} id=\"didomi-notice-disagree-button\" data-say=\"other-reject\">Disagree</button><button ${BUTTON} id=\"didomi-notice-agree-button\" data-say=\"other-accept\">Agree</button></div>"
        script="function act() { gone(); var host = document.createElement('div'); host.id = 'didomi-host'; host.innerHTML = '${second}'; document.body.appendChild(host); say('second-up'); }"
        ;;
    reload) script='function act() { location.reload(); }' ;;
    tab)
        script="function act() { window.open('/t-${run}'); }"
        program "/t-${run}" "<h1>THE-OTHER-TAB</h1><p>Our cookie notice, at length.</p>"
        ;;
    download)
        script="function act() { location.href = '/f-${run}'; }"
        page "$(jq --null-input --compact-output --arg path "/f-${run}" \
            '{path: $path, body: "THE-FILE of the terms", headers: {"content-type": "application/octet-stream", "content-disposition": "attachment; filename=\"terms.bin\""}}')" || exit 3
        ;;
    late)
        script="var html = '$(the_dialog '' | tr -d '\n')';
addEventListener('scroll', function () { say('scrolled'); }, { once: true });
addEventListener('load', function () {
  setTimeout(function () {
    document.body.insertAdjacentHTML('beforeend', html);
    say('shown');
    addEventListener('scroll', function () { say('scrolled-after'); }, { once: true });
  }, 5000);
});
function act() { gone(); }"
        dialog=''
        ;;
    esac
    if [ "${part}" = reload ]; then
        # The second copy shows the dialog again: the site kept nothing of the answer.
        page "$(jq --null-input --compact-output --arg path "${path}" \
            --arg one "$(the_page "${run}" one "${dialog}" "${script}")" \
            --arg two "$(the_page "${run}" two "$(the_dialog 2)" '')" \
            '{path: $path, times: [{body: $one}, {body: $two}]}')" || exit 3
    else
        program "${path}" "$(the_page "${run}" one "${dialog}" "${script}")"
    fi
}

LOG='[]'
# hits <path>: how often the site was asked for it, by the log in LOG.
hits() { jq --arg path "$1" '[.[] | select((.url | split("?")[0]) == $path)] | length' <<< "${LOG}"; }
# The answer without its long members, whole: `check` reads it as JSON.
brief() { jq --compact-output 'del(.dom_html, .headers, .console)' <<< "${BODY}" 2> /dev/null; }
reports() { check "$1" ".behavior.consent == {outcome: \"$2\", platform: \"onetrust\", asked: \"reject\", answered: \"reject\", layer: 1}" "$(brief)"; }

# visit <part> <engine> <host> [scroll depth]
visit() {
    local part="$1" engine="$2" host="$3" depth="${4:-0.5}"
    local run="$2-$1" path="/p-$2-$1" url before="${_failed}" unmet="${_unmet}" rid job_id stored mine
    url="http://${host}:8091${path}"
    echo "==> ${part}, ${engine}, ${host}"
    build "${part}" "${run}" "${path}"
    call POST /v1/fetch "{\"url\":\"${url}\",\"level\":3,\"max_retries\":0,\"persona\":{\"engines\":[\"${engine}\"]},\"behavior\":{\"dwell_ms\":3000,\"scroll_depth\":${depth}}}"
    expect 200 "${run}: the visit ends within the wall time of a fetch"
    if [ "${STATUS}" = 202 ]; then # carried on as a job: the rest is still judged, by its result
        rid="$(value .id)" job_id="$(value .job_id)"
        job_end "${job_id}" 240
        call GET "/v1/results/${rid}"
    fi
    note "after ${TOOK} s: $(value '"\(.outcome) \(.reason) \(.status) consent=\(.behavior.consent) patience=\(.behavior.patience_ms) dwell=\(.behavior.dwell_ms) scroll=\(.behavior.scroll_reached) ended_by=\(.behavior.scroll_ended_by) missing=\(.missing)"')"
    # A beacon may come a moment after the answer: wait for the first press, 10 s at most.
    for _ in $(seq 1 10); do
        LOG="$(pages_seen)"
        if [ "$(value .behavior.consent.answered)" != reject ] || [ "$(hits "/said/${run}/reject")" -ge 1 ]; then break; fi
        sleep 1
    done
    equal "${run}: one visitor: all the site was asked for this part came from one exit" \
        "$(jq --arg run "${run}" '[.[] | select(.url | contains($run)) | .from] | unique | length' <<< "${LOG}")" 1
    check "${run}: ok, status 200, no reason, one attempt on ${engine}" \
        ".outcome == \"ok\" and .status == 200 and .reason == null and (.attempts | length) == 1 and .attempts[0].engine == \"${engine}\"" "$(brief)"
    check "${run}: within reach time, patience, dwell, 30 s margin and 30 s for the answer" \
        "${TOOK} <= (120 + ((.behavior.patience_ms // 0) + (.behavior.dwell_ms // 0)) / 1000)" "$(brief)"
    equal "${run}: the page captured has the address asked" "$(value .final_url)" "${url}"

    if [ "${part}" != late ]; then
        equal "${run}: the refusal was pressed once" "$(hits "/said/${run}/reject")" 1
        equal "${run}: and by a hand (isTrusted)" \
            "$(jq --arg url "/said/${run}/reject?trusted=true" '[.[] | select(.url == $url)] | length' <<< "${LOG}")" 1
    fi
    equal "${run}: no acceptance was pressed" \
        "$(($(hits "/said/${run}/accept") + $(hits "/said/${run}/accept2") + $(hits "/said/${run}/other-accept")))" 0

    case "${part}" in
    plain)
        reports "${run}: answered, and the report says so" answered
        equal "${run}: the page was asked once" "$(hits "${path}")" 1
        ;;
    nothing)
        reports "${run}: a button that does nothing is still_shown" still_shown
        equal "${run}: the page was asked once" "$(hits "${path}")" 1
        ;;
    layer)
        if [ "$(hits "/said/${run}/layer-two")" -ge 1 ]; then
            reports "${run}: a dialog that goes on to a second layer is still_shown" still_shown
            equal "${run}: nothing on the second layer was pressed" "$(hits "/said/${run}/reject2")" 0
        else
            not_met "${run}: the second layer never showed"
        fi
        ;;
    replaced)
        if [ "$(hits "/said/${run}/second-up")" -ge 1 ]; then
            reports "${run}: the dialog pressed went away: answered, of its platform" answered
            equal "${run}: one answer only: the dialog that came after it was not pressed" "$(hits "/said/${run}/other-reject")" 0
        else
            not_met "${run}: the second dialog never showed"
        fi
        ;;
    reload)
        if [ "$(hits "${path}")" -ge 2 ]; then
            equal "${run}: the page was asked twice: the visit and the button's reload" "$(hits "${path}")" 2
            reports "${run}: the page went on to another document: answered" answered
            check "${run}: the page captured is the reloaded one" ".dom_html // \"\" | contains(\"copy-two-${run}\")"
            equal "${run}: one answer only: the dialog of the reloaded page was not pressed" "$(hits "/said/${run}/reject2")" 0
        else
            not_met "${run}: the site never saw the reload"
        fi
        ;;
    tab)
        if [ "$(hits "/t-${run}")" -ge 1 ]; then
            equal "${run}: the tab's address was asked once" "$(hits "/t-${run}")" 1
            equal "${run}: the page was asked once" "$(hits "${path}")" 1
            reports "${run}: the dialog stayed beside its tab: still_shown" still_shown
            check "${run}: captured is the page, not the tab" \
                "(.dom_html // \"\") | (contains(\"copy-one-${run}\") and (contains(\"THE-OTHER-TAB\") | not))"
        else
            not_met "${run}: the tab never asked the site"
        fi
        ;;
    download)
        if [ "$(hits "/f-${run}")" -ge 1 ]; then
            equal "${run}: the file was asked once" "$(hits "/f-${run}")" 1
            equal "${run}: the page was asked once" "$(hits "${path}")" 1
            reports "${run}: the dialog stayed beside its download: still_shown" still_shown
            check "${run}: the result is the page's, no file" ".download == null and ((.dom_html // \"\") | contains(\"copy-one-${run}\"))"
        else
            not_met "${run}: the file was never asked for"
        fi
        ;;
    late)
        equal "${run}: the page was asked once" "$(hits "${path}")" 1
        local shown after pressed outcome
        shown="$(hits "/said/${run}/shown")"
        after="$(hits "/said/${run}/scrolled-after")"
        pressed="$(hits "/said/${run}/reject")"
        outcome="$(value '.behavior.consent.outcome')"
        note "shown=${shown} scrolled before=$(hits "/said/${run}/scrolled") after=${after} pressed=${pressed} outcome=${outcome}"
        # Whatever the moment, the report agrees with what the site was told.
        if [ "${pressed}" = 0 ]; then
            check "${run}: nothing pressed, and the report says nothing was" \
                '.behavior.consent != null and .behavior.consent.answered == null and .behavior.consent.outcome != "answered" and .behavior.consent.outcome != "still_shown"' "$(brief)"
        else
            equal "${run}: pressed once" "${pressed}" 1
            reports "${run}: pressed, and the report says answered" answered
        fi
        if [ "${shown}" -ge 1 ] && [ "${after}" -ge 1 ]; then
            equal "${run}: a dialog 5 s late, with the page still being read, was answered" "${pressed}" 1
        else
            not_met "${run}: the reading was over before a dialog 5 s late could be met by a turn of the wheel"
        fi
        ;;
    esac

    rid="$(value '.id // empty')"
    mine="$(jq --compact-output --sort-keys '.behavior.consent' <<< "${BODY}" 2> /dev/null)"
    local answer="${BODY}"
    call GET "/v1/results/${rid}"
    stored="$(jq --compact-output --sort-keys '.behavior.consent' <<< "${BODY}" 2> /dev/null)"
    equal "${run}: the stored result says the same of the dialog" "${stored:-none}" "${mine:-missing}"
    BODY="${answer}"

    if [ "${_failed}" -gt "${before}" ] || [ "${_unmet}" -gt "${unmet}" ]; then
        echo "     the answer: $(brief | head -c 2500)"
        echo "     the site, of this part:"
        jq --raw-output --arg run "${run}" '.[] | select(.url | contains($run)) | "\(.at) \(.method) \(.host) \(.url)"' <<< "${LOG}" | head -n 30 | sed 's/^/     | /'
    fi
}

for engine in chromium firefox; do
    # The ordinary case first: a broken bench is not a find.
    visit plain "${engine}" page-a.test
    must check "${engine}: an ordinary dialog is answered on this stack" '.outcome == "ok" and .behavior.consent.outcome == "answered"' "$(brief)"
    must equal "${engine}: and the site is told of the press, so it can count them" "$(hits "/said/${engine}-plain/reject")" 1
    visit nothing "${engine}" page-b.test
    visit layer "${engine}" page-c.test
    visit replaced "${engine}" page-d.test
    visit reload "${engine}" page-e.test
    visit tab "${engine}" page-f.test
    visit download "${engine}" qa.kage.test
    visit late "${engine}" other.qa.test 1
done
finish
