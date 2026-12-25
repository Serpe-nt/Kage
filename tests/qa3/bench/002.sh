#!/usr/bin/env bash
# try: every level, both browsers, a page of my own and a batch
# limit: 15m
# expect: passed
set -uo pipefail
source "${QA3}/lib.sh"

up || exit 3

echo "==> a page of my own, at each level"
page '{"path":"/mine","body":"<!doctype html><title>Mine</title><h1>Mine</h1><p>A page of this try, with a few words on it.</p>"}'
for level in 0 1 2 3; do
    fetch "${PAGES}/mine" "${level}" '"timeout_ms":60000'
    must expect 200 "level ${level} answers"
    check "level ${level} read it" '.outcome == "ok" and .status == 200'
done
equal "the site was asked for it once a level" "$(asked /mine)" 4

echo "==> each browser"
for engine in chromium firefox; do
    fetch "${SITE}/landing" 3 "\"persona\":{\"engines\":[\"${engine}\"]},\"timeout_ms\":60000"
    expect 200 "${engine} answers"
    check "${engine} read it" ".outcome == \"ok\" and .attempts[-1].engine == \"${engine}\""
done

echo "==> a batch, its end, its rows and its webhook"
job "{\"type\":\"batch\",\"urls\":[\"${SITE}/listing?page=1\",\"${SITE}/listing?page=2\"],\"defaults\":{\"level\":0},\"webhook\":{\"url\":\"${HOOKS}/kage\",\"secret\":\"${HOOK_SECRET}\"}}"
must expect 201 "the batch is taken"
job_end "${JOB}" 120
check "both pages were read" '.state == "succeeded" and .items.succeeded == 2'
equal "the database says so too" "$(sql "SELECT count(*) FROM job_items WHERE job_id = '${JOB}' AND state = 'succeeded'")" 2
told() { jq --exit-status --arg id "${JOB}" 'any(.[]; .event == "job.completed" and .answered == 204 and .body.job.id == $id)' <<< "$(hooks_seen)"; }
must until_true 60 "the receiver was told of the end" told
pass "the webhook came, signed"
finish
