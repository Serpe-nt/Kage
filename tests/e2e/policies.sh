#!/usr/bin/env bash
# The policies an end-to-end world starts from: the shipped files, copied
# into the directory given, with two changes of the defaults:
# `active_hours` is `ignore` instead of `prefer`, so that no persona of a
# world sleeps, and `pacing` is `fast` instead of `human`, so that none
# goes on a break.
#
# The hours (F154). The worlds' personas are Germans (their proxies are
# DE): under `prefer` a persona is awake from 06:30 to 08:30 until 22:30 to
# 00:30 Berlin time (spec §11, "A persona's day"), a job never wakes one,
# and a job or a flow started at night waits for the morning
# (tests/e2e/guard.sh's flow was `queued` until 05:56 UTC on a run at 01:33
# UTC). The suite has to pass at any hour, and what it tests is not the
# hour: `ignore` is the policy that says so (spec §11: "`ignore` ignores
# the hour"), and the planner's handling of the hours is tested under a
# clock of its own one layer down
# (crates/kage-core/src/schedule/planner/tests.rs, schedule/day.rs).
#
# The breaks (F347). Under `human` a persona reads 4 to 14 pages of a host
# and then breaks, for a minute in the median and for longer than the 180 s
# of a synchronous fetch about one time in ten; after two to five such
# bursts it is away for 25 minutes in the median. A world often has one
# persona of an engine, and a step that asks for that engine, or for a
# session's persona, has nobody else to go to: its page is answered 202 by
# the draw of the day and not by what it tests (tests/e2e/api.sh's tenth
# page of the Firefox persona, run 51305681194; tests/e2e/guard.sh before
# it). `fast`, shipped too, has gaps of at most 1.2 s, no break and no
# visits. A step that is about pacing names its profile: load.sh, crawl.sh's
# rest, pool.sh's one seat, jobs.sh's page that waits, and `human` itself in
# fetch.sh and api.sh, on pages that are the first of their pacing and so
# wait for nothing. scripts/e2e-policies.test.mjs holds the suite to this,
# and docs/runbooks/repo.md has the list of the scripts.
#
# Usage: tests/e2e/policies.sh <directory>
set -euo pipefail
cd "$(dirname "$0")/../.."

dir="${1:?the directory to write the policies into}"
cp policies/*.yaml "${dir}/"
file="${dir}/domains.yaml"
# default <key> <shipped> <the suite's>: changes one of the defaults.
default() {
    [ "$(grep --count "^  $1: $2\$" "${file}")" = 1 ] \
        || { echo "FAIL: policies/domains.yaml has no one defaults' $1: $2 to change" >&2; exit 1; }
    sed --in-place "s/^  $1: $2\$/  $1: $3/" "${file}"
}
default active_hours prefer ignore
default pacing human fast
