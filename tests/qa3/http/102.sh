#!/usr/bin/env bash
# try: a caller's Authorization or Cookie is in no table, whatever the spelling of its name and wherever it is given
# limit: 15m
#
# From the documents: Kage never stores a caller's `Cookie` or `Authorization`
# (CLAUDE.md; docs/01-spec.md 16.4 and 19: the stored request keeps
# `[redacted]`), and a job that names one is refused with `header_denied`.
# A name with a space around it may be refused or taken as the header it is
# sent as; either way its value may not be stored.
#
# The values are made up at run time. Only names of tables, codes and yes or no
# are printed, never a value and never an answer's body.
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3
page '{"path":"/ok","body":"<h1>Ok</h1><p>A page with some words to read.</p>"}'

word() { echo "w$(head -c 9 /dev/urandom | od -An -tx1 | tr -d ' \n')"; }
# found_in <word>: the tables that have it in any column.
found_in() {
    sql "SELECT coalesce(string_agg(tablename, ',' ORDER BY tablename), '') FROM pg_tables WHERE schemaname = 'public' AND (xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM %I x WHERE position(%L in x::text) > 0', tablename, '$1'), false, true, '')))[1]::text::int > 0"
}
# arrived <word>: did the site get it as an Authorization or a Cookie?
arrived() { pages_seen | jq --arg w "$1" '[.[] | (.headers.authorization // "", .headers.cookie // "") | contains($w)] | any'; }
outcome() { echo "HTTP ${STATUS} $(value '.code // .outcome // .state // "-"')"; }
headers() { jq --null-input --compact-output --arg n "$1" --arg v "$2" '{($n): $v}'; }

echo "==> controls"
W="$(word)"
fetch "${PAGES}/ok" 0 "\"headers\":$(headers X-Api-Key "${W}")"
must equal "control: the finder finds a header that is kept" "$(found_in "${W}")" requests
for name in Authorization Cookie; do
    W="$(word)"
    fetch "${PAGES}/ok" 0 "\"headers\":$(headers "${name}" "s=${W}")"
    must equal "control: ${name} is taken" "${STATUS}" 200
    equal "control: ${name} reached the site" "$(arrived "${W}")" true
    equal "${name}: in no table" "$(found_in "${W}")" ""
done

echo "==> a fetch whose header name has white space around it"
for name in 'Authorization ' ' Authorization' $'Authorization\n' 'Cookie ' $'\tcookie'; do
    W="$(word)"
    shown="$(jq --null-input --compact-output --arg n "${name}" '$n')"
    fetch "${PAGES}/ok" 0 "\"headers\":$(headers "${name}" "s=${W}")"
    note "${shown}: $(outcome), reached the site: $(arrived "${W}")"
    equal "fetch, ${shown}: in no table" "$(found_in "${W}")" ""
done

# refused_job <what> <word>: the last call was a job that should be refused.
refused_job() {
    note "$1: $(outcome)"
    equal "$1: refused with header_denied" "$(value .code)" header_denied
    equal "$1: in no table" "$(found_in "$2")" ""
    JOB="$(value '.id // empty')"
    if [ -n "${JOB}" ]; then
        job_end "${JOB}" 90 > /dev/null
        note "$1: the job ended $(value .state); the value reached the site: $(arrived "$2")"
        equal "$1: in no table after the job" "$(found_in "$2")" ""
    fi
}

echo "==> a job"
W="$(word)"
call POST /v1/jobs "{\"type\":\"batch\",\"urls\":[\"${PAGES}/ok\"],\"defaults\":{\"level\":0,\"headers\":$(headers Authorization "s=${W}")}}"
must equal "control: a batch with an Authorization is refused" "$(value .code)" header_denied

W="$(word)"
call POST /v1/jobs "{\"type\":\"batch\",\"urls\":[\"${PAGES}/ok\"],\"defaults\":{\"level\":0,\"headers\":$(headers 'Authorization ' "s=${W}")}}"
refused_job "a batch, the name with a space behind it" "${W}"

W="$(word)"
call POST /v1/jobs "{\"type\":\"batch\",\"items\":[{\"url\":\"${PAGES}/ok\",\"headers\":{\"X-Trace\":\"1\"}}],\"defaults\":{\"level\":0,\"headers\":$(headers Authorization "s=${W}")}}"
refused_job "a batch whose items replace the headers of its defaults" "${W}"
finish
