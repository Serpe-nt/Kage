// The field campaign's runner (docs/runbooks/field-campaign.md, "A session
// runs it"): drives one site's batch of one day through the API of a
// running stack, then records what came of it from the store.
//
//   node field.mjs assign                    deal each country's sites to its personas (once)
//   node field.mjs policies                  write the round's domains.yaml and reload it
//   node field.mjs check <index>             the preflight alone: contacts no site
//   node field.mjs run <index> [--pass 2 --change <text>] [--dom] [--persona <id>]
//                                            the site's batch of today, watched and recorded
//                                            (--persona: the reader of a control)
//   node field.mjs record <index> --job <id> [--pass 2 --change <text>]
//                                            the record of a batch again, from the store
//   node field.mjs warmup                    the personas' warm-up, recorded (follow-up F85)
//   node field.mjs report <file> [--title <text>] [--prelude <file>] [--epilogue <file>]
//                                            the round's anonymised report from the records
//
// Everything private comes from the environment and stays in the private
// directory; the token is never printed or written:
//
//   KAGE_FIELD=1            the runner's guard: it never runs without it
//   KAGE_FIELD_SITES        the private sites file (JSON, tests/field/sites.example.json)
//   KAGE_FIELD_DIR          the private directory: records, sections, raw evidence
//   KAGE_API_URL            where the stack's API listens (loopback)
//   KAGE_FIELD_KEY          a key with the fetch, jobs, crawl, sessions and admin scopes
//   KAGE_FIELD_POSTGRES     the stack's Postgres container, read with psql
//   KAGE_FIELD_POLICIES     the private policies directory the stack reads (policies)
//   KAGE_FIELD_SHIPPED      the shipped policies to copy from (default policies/)
//   KAGE_FIELD_POLL_S       how often a batch is looked at (default 60)
//   KAGE_FIELD_KEEPALIVE_S  how often its session is used again (default 240)
//   KAGE_FIELD_FLUSH_S      how long to wait for the last bytes to be counted (default 40)
//   KAGE_FIELD_RETRY_S      the first wait before a failed call is made again (default 2, doubled each time)
import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  FIRST_WAIT_MS,
  hostOf,
  RefusedError,
  afterBlock,
  anonymousKey,
  attemptsFromMetrics,
  BLOCKS,
  consentIn,
  coolingFor,
  cookieNames,
  crawlRequest,
  dealPersonas,
  domainsFile,
  inWindow,
  leaks,
  localTime,
  mayHaveBegun,
  megabytes,
  pagesAllowed,
  parseSites,
  patiently,
  policyDifferences,
  policyEntry,
  redirectHosts,
  renderSection,
  renderVoid,
  renderWarmup,
  scrubPrivate,
  sessionIds,
  sessionRequest,
  siteOf,
  stopReason,
  vendorHints,
  windowEnd,
} from './lib.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, '..', '..');

const env = (name) => {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set`);
  return value;
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const say = (text) => console.log(`    ${text}`);
const writeJson = (path, value) => {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`);
};

/** The flags after the positional arguments: `--name value` and `--flag`. */
function flags(args) {
  const out = {};
  for (let i = 0; i < args.length; i += 1) {
    if (!args[i].startsWith('--')) continue;
    const name = args[i].slice(2);
    const next = args[i + 1];
    if (next === undefined || next.startsWith('--')) out[name] = true;
    else {
      out[name] = next;
      i += 1;
    }
  }
  return out;
}

/** What one call to the API or the store may take. */
const CALL_MS = 20_000;

/**
 * One call to the API with the round's key. Throws on a status the caller did
 * not expect: a `RefusedError` where the same call would be refused again.
 * An error has the answer's `status`; one without had no answer
 * (`mayHaveBegun` says what a job asked for so came to).
 */
async function api(method, path, { body, expect = [200], headers = {} } = {}) {
  const response = await fetch(`${env('KAGE_API_URL')}${path}`, {
    method,
    headers: {
      authorization: `Bearer ${env('KAGE_FIELD_KEY')}`,
      ...(body === undefined ? {} : { 'content-type': 'application/json' }),
      ...headers,
    },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(CALL_MS),
  });
  const text = await response.text();
  if (!expect.includes(response.status)) {
    const again = response.status >= 500 || [408, 425, 429].includes(response.status);
    throw Object.assign(new (again ? Error : RefusedError)(`${method} ${path}: ${response.status} ${text.slice(0, 600)}`), { status: response.status });
  }
  const type = response.headers.get('content-type') ?? '';
  return { status: response.status, body: type.includes('json') && text ? JSON.parse(text) : text };
}

/**
 * A call of the watch, made again a few times before it counts as failed
 * (F94), and while `again` says so of its last failure.
 */
const still = (what, act, again) =>
  patiently(what, act, {
    say,
    sleep,
    again,
    firstWaitMs: process.env.KAGE_FIELD_RETRY_S ? Number(process.env.KAGE_FIELD_RETRY_S) * 1000 : FIRST_WAIT_MS,
  });

/** The round's key id (the UUID inside `kage_<id>_<secret>`), never the secret. */
function keyId() {
  const match = /^kage_([0-9a-f]{32})_/.exec(env('KAGE_FIELD_KEY'));
  if (!match) throw new Error('KAGE_FIELD_KEY is not a Kage token');
  const hex = match[1];
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/**
 * One read-only query of the stack's store, its rows as JSON. Values reach
 * psql as variables (`:'name'`), quoted by psql, never spliced into the
 * text.
 */
function sql(query, vars) {
  const args = ['exec', '-i', env('KAGE_FIELD_POSTGRES'), 'psql', '--username', 'kage', '--dbname', 'kage'];
  args.push('--no-psqlrc', '--quiet', '--tuples-only', '--no-align', '--set', 'ON_ERROR_STOP=1');
  for (const [name, value] of Object.entries(vars)) args.push('--set', `${name}=${value}`);
  // jsonb prints on one line, where json_agg's own text breaks between rows.
  const script = `BEGIN TRANSACTION READ ONLY;\nSELECT coalesce(jsonb_agg(q), '[]'::jsonb) FROM (\n${query}\n) q;\nCOMMIT;\n`;
  const out = execFileSync('docker', args, { input: script, encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'], timeout: CALL_MS, killSignal: 'SIGKILL' });
  return JSON.parse(out.trim().split('\n').find((line) => line.startsWith('[')) ?? '[]');
}

const SITE_MATCH = `(request.domain = :'domain' OR right(request.domain, length(:'domain') + 1) = '.' || :'domain')`;

// The runbook's two queries (docs/runbooks/field-campaign.md, "What to
// record"), for one batch: its job, in place of a domain and a moment.
const RATES = `
SELECT request.level, attempt.engine, attempt.outcome,
       count(*) AS attempts,
       round(100.0 * count(*) / sum(count(*)) OVER (PARTITION BY request.level, attempt.engine), 1) AS percent
FROM attempts attempt
JOIN requests request ON request.id = attempt.request_id
WHERE request.job_id = :'job'
GROUP BY 1, 2, 3
ORDER BY 1, 2, 4 DESC`;
const WHO_BLOCKED = `
SELECT attempt.block ->> 'vendor' AS vendor, attempt.block ->> 'type' AS kind, count(*)
FROM attempts attempt
JOIN requests request ON request.id = attempt.request_id
WHERE request.job_id = :'job' AND attempt.block IS NOT NULL
GROUP BY 1, 2`;
const SITE_COUNTS = `
SELECT count(*) FILTER (WHERE (request.created_at AT TIME ZONE :'tz')::date = :'today'::date) AS today,
       count(*) AS site,
       count(DISTINCT (request.created_at AT TIME ZONE :'tz')::date) AS days
FROM requests request
WHERE request.api_key_id = :'key' AND request.created_at >= :'since' AND ${SITE_MATCH}`;
const ROUND_COUNT = `
SELECT count(*) AS round FROM requests request
WHERE request.api_key_id = :'key' AND request.created_at >= :'since'`;
// The store counts bytes by the hour. What the site's hour held before a
// batch began is taken off again (`bytes_before` of its request-pass<n>.json), or a
// batch begun mid-hour would be charged the hour's earlier traffic.
const SITE_BYTES = `
SELECT coalesce(sum(usage.bytes_up + usage.bytes_down), 0)::bigint AS bytes,
       coalesce(sum(usage.bytes_down), 0)::bigint AS down
FROM bandwidth_usage usage
WHERE usage.hour >= date_trunc('hour', :'from'::timestamptz) AND usage.hour <= :'to'::timestamptz
  AND (usage.domain = :'domain' OR right(usage.domain, length(:'domain') + 1) = '.' || :'domain')`;
const ROUND_BYTES = `
SELECT coalesce(sum(usage.bytes_up + usage.bytes_down), 0)::bigint AS bytes
FROM bandwidth_usage usage
WHERE usage.egress = 'pool' AND usage.hour >= date_trunc('hour', :'since'::timestamptz)`;
const BREAKERS = `
SELECT breaker.domain, breaker.state, breaker.block_count_1h, breaker.paused_until
FROM domain_breakers breaker
WHERE breaker.domain = :'domain' OR right(breaker.domain, length(:'domain') + 1) = '.' || :'domain'`;
// A scout is the registrable domain's; a round's policy key is that domain
// or one of its hosts.
const SCOUT = `
SELECT scout.persona_id, scout.since FROM site_scouts scout
WHERE scout.site = :'domain' OR right(:'domain', length(scout.site) + 1) = '.' || scout.site`;
// Every live persona's warm-up: the visits made and skipped, and when it
// was warmed (follow-up F85: Kage's own verdicts on them mean nothing).
const WARMUP = `
SELECT persona.id, persona.engine, persona.country, persona.warmup_visits, persona.warmed_at,
       count(event.id) FILTER (WHERE event.details ->> 'outcome' <> 'skipped') AS made,
       count(event.id) FILTER (WHERE event.details ->> 'outcome' = 'skipped') AS skipped,
       min(event.at) AS first_visit, max(event.at) AS last_visit
FROM personas persona
LEFT JOIN health_events event
  ON event.subject_id::text = persona.id::text AND event.kind = 'persona_warmup_visit'
WHERE persona.retired_at IS NULL
GROUP BY 1, 2, 3, 4, 5
ORDER BY 1`;
// Kage books what refused a warm-up visit on the host that was visited.
const WARMED_AT = `
SELECT DISTINCT event.details ->> 'domain' AS host FROM health_events event
WHERE event.kind = 'persona_warmup_visit' AND event.subject_id::text = :'persona' AND event.details ->> 'domain' IS NOT NULL`;
const ROBOTS = `
SELECT cache.origin, cache.status, cache.fetched_at
FROM robots_cache cache
WHERE cache.origin ~ ('^https?://([a-z0-9-]+\\.)*' || replace(:'domain', '.', '\\.') || '(:[0-9]+)?$')`;

function loadRound() {
  return parseSites(readFileSync(env('KAGE_FIELD_SITES'), 'utf8'));
}

/** The pages the round's key asked of a site and of the round, for the budget. */
function counts(round, site, now) {
  const today = localTime(now, site.timezone).date;
  const vars = { key: keyId(), since: round.since, domain: site.domain, tz: site.timezone, today };
  const [mine] = sql(SITE_COUNTS, vars);
  const [all] = sql(ROUND_COUNT, vars);
  return { today: Number(mine.today), site: Number(mine.site), days: Number(mine.days), round: Number(all.round) };
}

function roundBytes(round) {
  return Number(sql(ROUND_BYTES, { since: round.since })[0].bytes);
}

/** The hosts a persona's warm-up visited. */
const warmedAt = (persona) => sql(WARMED_AT, { persona }).map((row) => row.host);

/** The bytes counted for a site from the hour of `from` to `to`. */
function siteBytes(site, from, to) {
  return Number(sql(SITE_BYTES, { from: from.toISOString(), to: to.toISOString(), domain: site.domain })[0].bytes);
}

/**
 * The preflight: everything that must hold before a batch begins. Contacts
 * no site; returns what the batch may do, or throws with the reason.
 */
async function preflight(round, site, now = new Date(), { pass = 1 } = {}) {
  const problems = [];
  const ready = await api('GET', '/readyz', { expect: [200, 503] });
  if (ready.status !== 200) problems.push(`the stack is not ready: ${JSON.stringify(ready.body).slice(0, 300)}`);
  const pool = (await api('GET', '/v1/admin/pool')).body;
  const bytes = roundBytes(round);
  const stop = stopReason(pool, bytes, round.stops);
  if (stop) problems.push(`stop: ${stop}`);
  if (!site.persona) problems.push(`site ${site.index} has no persona: run \`assign\` first`);
  let persona = null;
  if (site.persona) {
    persona = (await api('GET', `/v1/admin/personas/${site.persona}`)).body;
    if (persona.state !== 'active' || !persona.ready) {
      problems.push(`the site's persona is ${persona.state}${persona.cooling_reason ? ` (${persona.cooling_reason})` : ''}, ready ${persona.ready}`);
    }
    if (!Array.isArray(persona.cooldowns)) problems.push("this Kage does not say until when a persona cools (`cooldowns`): a block could not be judged");
    else {
      // A refusal of the day before may cool it still, and Kage keeps it
      // off the one host that showed it only.
      const cools = coolingFor(persona, site, {
        spared: [...round.warmup_hosts, ...warmedAt(site.persona), ...round.sites.filter((one) => one.index !== site.index).flatMap((one) => [one.domain, ...sentTo(one)])],
        sentTo: sentTo(site),
      });
      if (cools) problems.push(`the site refused its persona, which cools for ${cools.host} until ${cools.until.toISOString()}`);
    }
    if (!site.control && (persona.engine !== site.engine || persona.country !== site.country)) {
      problems.push(`the site's persona is ${persona.engine} in ${persona.country}, the sites file says ${site.engine} in ${site.country}`);
    }
  }
  const host = new URL(site.seed).hostname;
  const view = (await api('GET', `/v1/policies/domains/${encodeURIComponent(host)}`)).body;
  for (const [field, want, found] of policyDifferences(site, view)) {
    problems.push(`the policy of ${host} has ${field} ${JSON.stringify(found)}, the round's entry ${JSON.stringify(want)}`);
  }
  if (view.paused_until && Date.parse(view.paused_until) > now.getTime()) problems.push(`the site is paused until ${view.paused_until}`);
  for (const breaker of sql(BREAKERS, { domain: site.domain })) {
    if (breaker.state !== 'closed') problems.push(`the breaker of ${breaker.domain} is ${breaker.state}`);
  }
  if (!inWindow(site, now)) {
    problems.push(`it is ${localTime(now, site.timezone).clock} in ${site.timezone}, outside ${site.window.from} to ${site.window.until}`);
  }
  const counted = counts(round, site, now);
  const allowed = pagesAllowed(site, round.budget, counted, { secondPass: pass > 1 });
  if (allowed.reason) problems.push(`budget: ${allowed.reason}`);
  return { problems, pool, persona, counted, pages: allowed.pages, bytes };
}

/**
 * A session pinned to the site's persona: the next id until one lands on
 * it (a new session goes to the ready persona with the fewest open ones).
 * Throws when none of the ids does, or when the batch is over meanwhile.
 * `batch.session` is the id asked for from before it is asked, so that
 * whatever goes wrong the session can be closed.
 */
async function pin(round, site, date, batch) {
  let tried = 0;
  for (const id of sessionIds(round, site, date)) {
    if (batch.over) break;
    batch.session = id;
    const opened = await openSession(batch, 'opening the session', { body: sessionRequest(site, id), expect: [200, 201, 409] });
    if (opened.status === 409) throw new Error(`no persona may hold a session for site ${site.index}: ${opened.body.code}`);
    if (opened.body.persona.id === site.persona) return opened.body;
    tried += 1;
    await still('closing the session of another persona', () => closeSession(id));
  }
  throw new Error(batch.over ? 'the batch is over' : `no session of ${tried} landed on site ${site.index}'s persona`);
}

/**
 * Opens or keeps a session. `batch.opening` is the call under way, which
 * would open the session again were it closed meanwhile; nothing is asked
 * again once the batch is over.
 */
function openSession(batch, what, request) {
  const opening = still(what, () => api('POST', '/v1/sessions', request), () => !batch.over);
  batch.opening = opening.catch(() => undefined);
  return opening;
}

/** Every item of a job with its result, page by page. */
async function itemsOf(job) {
  const items = [];
  let cursor = null;
  do {
    const page = (
      await api('GET', `/v1/jobs/${job}/items?limit=200&results=true${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ''}`)
    ).body;
    items.push(...page.items);
    cursor = page.next_cursor;
  } while (cursor);
  return items;
}

const ENDED = ['succeeded', 'partial', 'failed', 'cancelled'];

/**
 * A control is read by a persona of the day that reads a site of the round
 * too (a control is no site of the round): the one `--persona` names.
 */
function withReader(site, options) {
  if (!options.persona) return site;
  if (!site.control) throw new Error(`site ${site.index} is read by its own persona; --persona is for a control`);
  return { ...site, persona: options.persona };
}

const closeSession = (id) => api('DELETE', `/v1/sessions/${encodeURIComponent(id)}`, { expect: [200, 204, 404] });

/** A word of a command as a shell takes it. */
const quoted = (word) => `'${String(word).replaceAll("'", `'\\''`)}'`;

/** The calls that end a batch, to make by hand where the runner cannot. */
const byHand = ({ job, session, ended }) => [
  ...(job && !ended ? [`POST /v1/jobs/${job}/cancel`] : []),
  ...(session ? [`DELETE /v1/sessions/${session}`] : []),
];

const LOOK_FOR_IT = 'look for a crawl of the round among the running jobs and cancel it';

/**
 * Ends a batch nobody watches: cancels its crawl and closes its session,
 * each tried as patiently as a call of the watch. What cannot be done is
 * said, with the call to make by hand.
 */
async function abandon(batch) {
  batch.over = true;
  // A session closed before the call that opens it was answered would open
  // after it.
  await batch.opening;
  // The crawl may be on its way: its id is needed to cancel it.
  await batch.asked?.catch(() => undefined);
  const steps = [
    ...(batch.job && !batch.ended ? [['cancelling the crawl', () => api('POST', `/v1/jobs/${batch.job}/cancel`)]] : []),
    ...(batch.session ? [['closing the session', () => closeSession(batch.session)]] : []),
  ];
  const calls = byHand(batch);
  for (const [place, [what, act]] of steps.entries()) {
    try {
      await still(what, act);
      say(`${what}: done`);
      if (calls[place].startsWith('DELETE')) batch.session = null;
    } catch (error) {
      say(`WARNING: ${what} failed (${error.message}): do it by hand, ${calls[place]}`);
    }
  }
  if (batch.lost && !batch.job) say(`WARNING: no answer to the crawl request came: ${LOOK_FOR_IT}`);
}

const SIGNALS = ['SIGINT', 'SIGTERM', 'SIGHUP'];

/** Signals this close together are one stop: a closing terminal sends several. */
const ONE_STOP_MS = 1000;

/**
 * Rejects when the runner is told to stop (Ctrl-C, a closed terminal, a time
 * limit), having said at once what ends the batch by hand. From then on the
 * batch is over: nothing more is begun. Another signal, whichever, ends the
 * runner on the spot.
 */
const toldToStop = (batch) =>
  new Promise((_, reject) => {
    let stopped = null;
    for (const signal of SIGNALS) {
      process.on(signal, () => {
        if (stopped !== null) {
          if (Date.now() - stopped >= ONE_STOP_MS) process.exit(1);
          return;
        }
        stopped = Date.now();
        batch.over = true;
        const calls = byHand(batch);
        // Asked for and not answered: Kage may have the crawl already.
        if (batch.asked && !batch.job) calls.unshift(LOOK_FOR_IT);
        const nothing = batch.ended ? 'nothing is left to end' : 'nothing was begun';
        say(`stopped by ${signal}: ending the batch; if this does not get to its end: ${calls.join(', ') || nothing}`);
        reject(new Error(`the runner was stopped by ${signal}`));
      });
    }
  });

/**
 * Watches a batch to its end, or ends it, and returns why it ended. Every
 * call is made again a few times (`still`); it throws when one goes on
 * failing, and the batch then has nobody to stop it.
 */
async function watch(round, site, pinned, batch, started) {
  const { job, session } = batch;
  const look = () => still('the look at the crawl', async () => (await api('GET', `/v1/jobs/${job}`)).body);
  const end = windowEnd(site, started);
  const pollMs = Number(process.env.KAGE_FIELD_POLL_S ?? 60) * 1000;
  const keepaliveMs = Number(process.env.KAGE_FIELD_KEEPALIVE_S ?? 240) * 1000;
  let lastKeepalive = Date.now();
  const seen = new Set();
  for (;;) {
    await sleep(pollMs);
    let view = await look();
    if (batch.over) return 'over';
    batch.ended = ENDED.includes(view.state);
    if (batch.ended) return `${view.state}${view.crawl?.ended ? ` (${view.crawl.ended})` : ''}`;
    const now = new Date();
    let cancel = null;
    for (const item of await still('the look at the pages', () => itemsOf(job))) {
      if (seen.has(item.seq) || !item.result || item.result.state !== 'finished') continue;
      seen.add(item.seq);
      const result = item.result;
      say(`page ${item.seq}: ${result.outcome} ${result.status ?? '-'}${result.block ? ` ${result.block.vendor} ${result.block.type}` : ''}`);
      if (result.persona && result.persona.id !== site.persona) cancel = `a page was read by another persona (${result.persona.id})`;
      if (BLOCKS.includes(result.outcome)) {
        const persona = await still("the look at the persona", async () => (await api('GET', `/v1/admin/personas/${site.persona}`)).body);
        const shownBy = hostOf(result.final_url);
        const after = afterBlock(persona, site, end, shownBy);
        // Who showed the block decides where it cools the persona.
        if (after.until === null && shownBy === null) cancel = `a block (${result.outcome}) on an address the result does not name`;
        else if (after.until === null) say(`a block (${result.outcome}) cost the persona no cooldown; the day goes on`);
        else if (after.ends_day) cancel = `a block (${result.outcome}) cools the persona until ${after.until.toISOString()}, past the site's day`;
        else say(`a block (${result.outcome}) cools the persona until ${after.until.toISOString()}; the day goes on`);
      }
    }
    if (!cancel && now >= end) cancel = `the site's day ended at ${site.window.until} ${site.timezone}`;
    // Under `enforce` a robots.txt that could not be had holds the batch,
    // and the scout would ask the site again every `robots.error_ttl`: a
    // refusal is the site's answer for the day.
    if (!cancel && view.paused?.reason === 'robots_unavailable') {
      cancel = 'its robots.txt could not be had by the scout (robots_unavailable), so nothing may be read under enforce';
    }
    if (!cancel && view.paused?.until && Date.parse(view.paused.until) >= end.getTime()) {
      cancel = `the batch waits until ${view.paused.until} (${view.paused.reason}), past the site's day`;
    }
    if (!cancel) {
      const stop = await still('the look at the stops', async () => stopReason((await api('GET', '/v1/admin/pool')).body, roundBytes(round), round.stops));
      if (stop) cancel = `stop: ${stop}`;
    }
    if (!cancel && !batch.over && Date.now() - lastKeepalive >= keepaliveMs) {
      const kept = await openSession(batch, 'keeping the session', { body: sessionRequest(pinned, session), expect: [200, 201] });
      lastKeepalive = Date.now();
      // One that had ended was opened anew, and may be another persona's.
      if (kept.body.persona.id !== site.persona) cancel = `the session was opened again on another persona (${kept.body.persona.id})`;
    }
    if (batch.over) return 'over';
    if (cancel) {
      say(`cancelling: ${cancel}`);
      await still('the cancel', () => api('POST', `/v1/jobs/${job}/cancel`));
      const patience = Date.now() + 5 * 60_000;
      while (Date.now() < patience && !ENDED.includes(view.state)) {
        await sleep(Math.min(5000, pollMs));
        view = await look();
      }
      batch.ended = ENDED.includes(view.state);
      if (!batch.ended) say(`WARNING: the crawl is still ${view.state} five minutes after its cancel: look at it by hand, GET /v1/jobs/${job}`);
      return `cancelled by the runner: ${cancel}`;
    }
  }
}

/** Runs a site's batch of today and records it. */
async function run(round, site, options) {
  const started = new Date();
  const date = localTime(started, site.timezone).date;
  const check = await preflight(round, site, started, { pass: options.pass });
  if (check.problems.length > 0) {
    for (const problem of check.problems) say(`refused: ${problem}`);
    throw new Error(`site ${site.index} cannot be read now`);
  }
  say(`site ${site.index}: ${check.pages} pages allowed; ${check.counted.site} asked of it before, ${check.counted.round} in the round, ${megabytes(check.bytes)} MB used by the round`);
  // A control's session asks for its reader of the day by that persona's
  // country and engine, as a site's does for its own.
  const pinned = site.control ? { ...site, country: check.persona.country, engine: check.persona.engine } : site;
  const include = options.dom ? ['headers', 'extract', 'dom'] : ['headers', 'extract'];
  // `lost`: an answer to the crawl request that may have begun it did not
  // come; `ended`: the crawl is known to have; `over`: the runner begins nothing more.
  const batch = { job: null, session: null, asked: null, opening: null, lost: false, ended: false, over: false };
  const again = () =>
    [
      `record ${site.index} --job ${batch.job}`,
      ...(options.pass > 1 ? [`--pass ${options.pass}`] : []),
      ...(options.change ? [`--change ${quoted(options.change)}`] : []),
      ...(site.control ? [`--persona ${site.persona}`] : []),
    ].join(' ');
  const read = async () => {
    const session = await pin(round, pinned, date, batch);
    say(`session ${session.id} pinned to the site's persona (${session.persona.engine}, ${session.persona.country})`);
    let begun = { started_at: started.toISOString(), bytes_before: await still("the count of the site's bytes", () => siteBytes(site, started, started)) };
    if (batch.over) return null;
    const request = crawlRequest(round, site, { sessionId: session.id, pages: check.pages, include });
    batch.asked = still(
      'the crawl request',
      () =>
        api('POST', '/v1/jobs', {
          body: request,
          expect: [200, 201],
          headers: { 'idempotency-key': `${round.round}-${site.index}-${date}-p${options.pass}${options.rerun ? `-r${options.rerun}` : ''}` },
        }).catch((error) => {
          batch.lost ||= mayHaveBegun(error);
          throw error;
        }),
      // Once the batch is over no crawl is begun. One that may have been
      // begun may read the site already: the same request again names it,
      // and it is cancelled then.
      () => !batch.over || batch.lost,
    ).then((created) => {
      batch.job = created.body.id;
      if (batch.over) say(`crawl ${batch.job} was accepted meanwhile; ends by hand with ${byHand(batch).join(', ')}`);
      return created;
    });
    const created = await batch.asked;
    if (created.status === 200) {
      // The crawl was there: an earlier run of the same batch wrote down how
      // it began, and the site's bytes of now hold its own. Where none did,
      // it is a try of this run whose answer was lost, or nobody knows.
      const first = requestOf(site, batch.job, new Date(created.body.created_at));
      if (first) begun = { started_at: first.started_at, bytes_before: first.bytes_before ?? null };
      else if (!batch.lost) begun = { started_at: created.body.created_at, bytes_before: null };
    }
    const dir = join(env('KAGE_FIELD_DIR'), date, `site-${site.index}`);
    writeJson(join(dir, `request-pass${options.pass}.json`), scrubPrivate({ ...request, session: session.id, job: batch.job, ...begun }));
    // Written for a stopped batch too: the record that is made of it reads it.
    if (batch.over) return null;
    say(`crawl ${batch.job} accepted (${created.status}); ends by hand with ${byHand(batch).join(', ')}`);
    return { ended: await watch(round, site, pinned, batch, started), begun };
  };
  const stopped = toldToStop(batch);
  let done;
  try {
    done = await Promise.race([read(), stopped]);
  } catch (error) {
    // Nobody watches the batch any more, so it may not go on reading.
    say(`the batch failed: ${error.message}`);
    await abandon(batch);
    throw new Error(batch.job ? `site ${site.index}'s batch is no longer watched; its record: \`${again()}\`` : `site ${site.index}'s batch ${batch.lost ? 'may have begun' : 'did not begin'}`);
  }
  const { ended, begun } = done;
  const { session } = batch;
  say(`the batch ended: ${ended}`);
  const finish = async () => {
    // Closes the session, and cancels a crawl that is not known to have ended.
    await abandon(batch);
    return still('the record', () =>
      record(round, site, { job: batch.job, session, started: new Date(begun.started_at), ended, pass: options.pass, change: options.change, persona: check.persona, bytesBefore: begun.bytes_before }),
    );
  };
  const finished = finish();
  try {
    return await Promise.race([finished, stopped]);
  } catch (error) {
    // Stopped before its session was closed: that much is still done.
    if (batch.session) await abandon(batch);
    throw new Error(`the batch ended and has no record (${error.message}): \`${again()}\``);
  }
}

/** What `run` wrote down of a batch as it began; null when that was not here, or was another batch. */
function requestOf(site, job, created) {
  // The day is the runner's at the start; the job was made moments later.
  const dates = new Set([created, new Date(created.getTime() - 3_600_000)].map((at) => localTime(at, site.timezone).date));
  for (const date of dates) {
    const dir = join(env('KAGE_FIELD_DIR'), date, `site-${site.index}`);
    if (!existsSync(dir)) continue;
    // One of each pass; `request.json` is how an earlier runner called it.
    for (const name of readdirSync(dir).filter((entry) => /^request.*\.json$/.test(entry))) {
      const request = JSON.parse(readFileSync(join(dir, name), 'utf8'));
      if (request.job === job) return request;
    }
  }
  return null;
}

/** What a batch came to, from the API and the store: the private record and the section. */
async function record(round, site, { job, session = null, started = null, ended = null, pass = 1, change = null, persona = null, bytesBefore = null }) {
  const view = (await api('GET', `/v1/jobs/${job}`)).body;
  // A cancel is taken at once and done when the page under way is read.
  if (!ENDED.includes(view.state)) throw new Error(`the crawl is still ${view.state}: its record is made once it has ended`);
  // The forwarder's counts reach the store every `bandwidth.flush_interval`
  // (30 s): the last page's bytes are there after one more.
  const flushMs = Number(process.env.KAGE_FIELD_FLUSH_S ?? 40) * 1000;
  await sleep(Math.min(flushMs, Math.max(0, Date.parse(view.finished_at ?? new Date().toISOString()) + flushMs - Date.now())));
  const reader = persona ?? (await api('GET', `/v1/admin/personas/${site.persona}`)).body;
  const items = await itemsOf(job);
  const begun = started ? null : requestOf(site, job, new Date(view.created_at));
  const from = started ?? new Date(begun?.started_at ?? view.started_at ?? view.created_at);
  const to = new Date(view.finished_at ?? Date.now());
  const date = localTime(from, site.timezone).date;
  // A page the site was asked for has an attempt; one the batch's end left
  // unread (a cancel, a stop) has none and is counted apart.
  const unread = items
    .filter((item) => !item.result || item.result.attempts.length === 0)
    .map((item) => ({ seq: item.seq, url: item.url, reason: item.result?.reason ?? item.error ?? item.state }));
  const pages = items
    .filter((item) => item.result && item.result.attempts.length > 0)
    .map((item) => {
      const result = item.result;
      const last = result.attempts.at(-1) ?? {};
      return {
        seq: item.seq,
        url: item.url,
        depth: item.crawl?.depth ?? null,
        reached: item.crawl?.reached ?? null,
        backs: item.crawl?.backs ?? null,
        outcome: result.outcome,
        status: result.status ?? null,
        reason: result.reason ?? null,
        attempts: result.attempts.length,
        persona: result.persona?.id ?? null,
        block: result.block ? { vendor: result.block.vendor, type: result.block.type, confidence: result.block.confidence, evidence: result.block.evidence } : null,
        total_ms: result.timing?.total_ms ?? last.total_ms ?? null,
        patience_ms: result.behavior?.patience_ms ?? null,
        scroll_ended_by: result.behavior?.scroll_ended_by ?? null,
        scroll_reached: result.behavior?.scroll_reached ?? null,
        dwell_ms: result.behavior?.dwell_ms ?? null,
        waited_ms: result.pacing?.waited_ms ?? null,
        word_count: result.extract?.word_count ?? null,
        thin_content: result.extract?.thin_content ?? null,
        lang: result.extract?.lang ?? null,
        title: result.extract?.title ?? null,
        robots: result.robots ?? null,
        vendors: vendorHints(result.headers),
        cookies: cookieNames(result.headers),
        redirects: result.redirects?.length ?? 0,
        redirected_to: result.redirects ?? [],
        final_url: result.final_url ?? null,
      };
    });
  // A batch that kept its documents (`--dom`): the consent dialog each
  // carries, by name only; the document stays in the stack.
  for (const page of pages) {
    const item = items.find((one) => one.seq === page.seq);
    const artifact = item?.result?.artifacts?.dom_html;
    if (!artifact) continue;
    // Kage keeps a document for a while only: one that is gone was not read,
    // which is no "none", and no reason to have no record.
    const kept = await api('GET', `/v1/artifacts/${artifact}`, { expect: [200, 404] });
    if (kept.status === 404) page.consent_unread = 'the document is gone';
    else page.consent = consentIn(kept.body);
  }
  const metrics = attemptsFromMetrics((await api('GET', '/metrics')).body, site.domain);
  const before = bytesBefore ?? begun?.bytes_before ?? null;
  if (before === null) say("WARNING: no count of the site's bytes from before the batch: its hour's earlier traffic is in the figure");
  const bytes = Math.max(0, siteBytes(site, from, to) - (before ?? 0));
  const robotsRows = sql(ROBOTS, { domain: site.domain });
  const scout = sql(SCOUT, { domain: site.domain })[0] ?? null;
  const fetched = pages.filter((page) => page.robots?.fetched).length;
  const disallowed = pages.filter((page) => page.robots && page.robots.allowed === false).length;
  const blocks = pages.filter((page) => page.block).map((page) => ({ ...page.block, outcome: page.outcome }));
  const readers = [...new Set(pages.map((page) => page.persona).filter(Boolean))];
  // A wall a person meets too (a page behind a sign-in, a consent wall) is
  // recorded as the block it is, and is no refusal of the visitor.
  const hard = blocks.some((block) => !(block.vendor === 'generic' && ['login_wall', 'consent_wall'].includes(block.type)));
  const kept = {
    round: round.round,
    index: site.index,
    pass,
    change,
    date,
    job,
    session,
    started_at: from.toISOString(),
    finished_at: to.toISOString(),
    persona: {
      id: reader.id,
      engine: reader.engine,
      country: reader.country,
      claimed_os: reader.claimed_os,
    },
    readers,
    rates: sql(RATES, { job }),
    who_blocked: sql(WHO_BLOCKED, { job }),
    pages,
    unread,
    blocks,
    metrics,
    crawl: view.crawl ?? null,
    skipped: view.crawl?.skipped ?? {},
    robots: `${robotsRows.length} origin(s) asked by the scout, ${fetched} of ${pages.length} results with a verdict, ${disallowed} disallowed`,
    scout: scout ? { persona: scout.persona_id, since: scout.since, is_reader: scout.persona_id === site.persona } : null,
    ended: ended ?? `${view.state}${view.crawl?.ended ? ` (${view.crawl.ended})` : ''}`,
    pacing: `${site.entry.pacing} (locked)`,
    bytes,
    bytes_before: before,
    decision: decide(site, pass, hard, pages),
  };
  const dir = join(env('KAGE_FIELD_DIR'), date, `site-${site.index}`);
  writeJson(join(dir, `record-pass${pass}.json`), scrubPrivate(kept));
  writeJson(join(env('KAGE_FIELD_DIR'), 'records', `site-${site.index}-pass${pass}.json`), scrubPrivate(kept));
  say(`site ${site.index}: ${pages.length} pages, ${blocks.length} blocked, ${megabytes(kept.bytes)} MB; readers ${readers.length}; ${kept.decision}`);
  if (readers.length > 1 || (readers[0] && readers[0] !== site.persona)) say(`WARNING: the site was read by ${readers.length} personas`);
  return kept;
}

function decide(site, pass, blocked, pages) {
  if (site.control) return blocked ? 'the control was blocked: look at the stack before anything else' : 'control read as expected';
  if (pages.length === 0) return 'nothing read: the batch ended before its first page';
  if (!blocked) {
    const passed = pages.filter((page) => page.outcome === 'challenge_passed').length;
    return passed > 0
      ? `keep; ${passed} challenge(s) passed: pass 2 may try one change`
      : `keep: no refusal in ${pages.length} pages`;
  }
  return pass === 1 ? 'pass 2: one change, to be approved' : 'refuses a gentle visitor: left alone for the round';
}

/** The records of a site, pass by pass. */
function recordsOf(index) {
  const dir = join(env('KAGE_FIELD_DIR'), 'records');
  return [1, 2]
    .map((pass) => join(dir, `site-${index}-pass${pass}.json`))
    .filter((path) => existsSync(path))
    .map((path) => JSON.parse(readFileSync(path, 'utf8')));
}

/** The records of batches of a site that were set aside (`site-7-void-…`). */
function voidsOf(index) {
  const dir = join(env('KAGE_FIELD_DIR'), 'records');
  if (!existsSync(dir)) return [];
  return readdirSync(dir)
    .filter((entry) => entry.startsWith(`site-${index}-void-`))
    .sort()
    .map((name) => JSON.parse(readFileSync(join(dir, name), 'utf8')));
}

/** The hosts the records of a site show it to have sent its pages to. */
const sentTo = (site) => redirectHosts([...recordsOf(site.index), ...voidsOf(site.index)]);

/** The private record of the personas' warm-up, for the report's section on it. */
function warmup() {
  const rows = sql(WARMUP, {});
  writeJson(join(env('KAGE_FIELD_DIR'), 'records', 'warmup.json'), { at: new Date().toISOString(), personas: rows });
  const made = rows.reduce((sum, row) => sum + Number(row.made), 0);
  const skipped = rows.reduce((sum, row) => sum + Number(row.skipped), 0);
  say(`${rows.length} personas: ${made} warm-up visits made, ${skipped} skipped, ${rows.filter((row) => row.warmed_at).length} warmed`);
}

/** The anonymised report of the round: one section per site that has a record. */
function report(round, file, title, options = {}) {
  const sections = [];
  const firstBatch = {};
  const reported = [];
  for (const site of round.sites) {
    const passes = recordsOf(site.index);
    if (passes.length === 0) continue;
    firstBatch[site.index] = passes[0].started_at;
    reported.push(...passes);
    sections.push(renderSection(site, passes));
    for (const aside of voidsOf(site.index)) {
      reported.push(aside);
      sections.push(renderVoid(site, aside));
    }
  }
  const warmed = join(env('KAGE_FIELD_DIR'), 'records', 'warmup.json');
  if (existsSync(warmed)) sections.push(renderWarmup(round, JSON.parse(readFileSync(warmed, 'utf8')).personas, firstBatch));
  // The round's own words before and after the sections, written by hand.
  const part = (name) => (options[name] ? readFileSync(options[name], 'utf8').replace(/\n*$/, '\n') : null);
  const text = [part('prelude') ?? `# ${title}\n`, ...sections, part('epilogue')].filter(Boolean).join('\n');
  const found = leaks(text, round, redirectHosts(reported));
  if (found.length > 0) throw new Error(`the report would carry ${found.join(', ')}: nothing written`);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, text);
  say(`${sections.length} sections written to ${file}`);
}

/** Deals the personas, once, and writes them into the sites file. */
async function assign(round) {
  if (round.sites.some((site) => !site.control && site.persona)) throw new Error('the personas are dealt already');
  const listed = (await api('GET', '/v1/admin/personas')).body;
  const personas = (listed.personas ?? listed).map((persona) => ({
    id: persona.id,
    country: persona.country,
    engine: persona.engine,
    claimed_os: persona.claimed_os,
    state: persona.state,
  }));
  const dealt = dealPersonas(round, personas);
  const path = env('KAGE_FIELD_SITES');
  const file = JSON.parse(readFileSync(path, 'utf8'));
  for (const one of dealt) {
    const site = file.sites.find((entry) => entry.index === one.index);
    Object.assign(site, { persona: one.persona, engine: one.engine, claimed_os: one.claimed_os });
  }
  file.draw = { at: new Date().toISOString(), seed: file.draw_seed, personas: personas.length, dealt };
  writeFileSync(path, `${JSON.stringify(file, null, 2)}\n`);
  parseSites(readFileSync(path, 'utf8'));
  for (const one of dealt) say(`site ${one.index}: a ${one.engine} persona (${one.claimed_os}) in ${one.country}`);
}

/** Writes the round's policies into the private directory and has the stack reload them. */
async function policies(round) {
  const dir = env('KAGE_FIELD_POLICIES');
  const shipped = process.env.KAGE_FIELD_SHIPPED ?? join(repo, 'policies');
  mkdirSync(dir, { recursive: true });
  // The other files are the shipped ones until the round changes one (a
  // signature, a pacing profile): a change of the round's is kept.
  for (const name of readdirSync(shipped).filter((entry) => entry.endsWith('.yaml'))) {
    if (name !== 'domains.yaml' && !existsSync(join(dir, name))) copyFileSync(join(shipped, name), join(dir, name));
  }
  writeFileSync(join(dir, 'domains.yaml'), domainsFile(readFileSync(join(shipped, 'domains.yaml'), 'utf8'), round));
  const reloaded = await api('POST', '/v1/admin/policies/reload', { expect: [200, 422] });
  if (reloaded.status !== 200) throw new Error(`the stack refused the round's policies: ${JSON.stringify(reloaded.body).slice(0, 600)}`);
  say(`the round's ${round.sites.length} entries are in force`);
}

async function main() {
  if (process.env.KAGE_FIELD !== '1') {
    console.error('error: the field runner reads real sites; it runs only with KAGE_FIELD=1, on the owner\'s approval');
    process.exit(2);
  }
  const [command, index, ...rest] = process.argv.slice(2);
  const options = flags(rest);
  const round = loadRound();
  switch (command) {
    case 'assign':
      return assign(round);
    case 'policies':
      return policies(round);
    case 'warmup':
      return warmup();
    case 'entry':
      return process.stdout.write(policyEntry(siteOf(round, index), { key: anonymousKey(siteOf(round, index)) }));
    case 'check': {
      const check = await preflight(round, withReader(siteOf(round, index), options), new Date(), { pass: Number(options.pass ?? 1) });
      for (const problem of check.problems) say(`refused: ${problem}`);
      say(check.problems.length ? 'the batch may not begin' : `the batch may begin: ${check.pages} pages`);
      return undefined;
    }
    case 'run':
      return run(round, withReader(siteOf(round, index), options), {
        pass: Number(options.pass ?? 1),
        change: options.change ?? null,
        dom: Boolean(options.dom),
        rerun: options.rerun ?? null,
      });
    case 'record':
      return record(round, withReader(siteOf(round, index), options), {
        job: options.job,
        pass: Number(options.pass ?? 1),
        change: options.change ?? null,
      });
    case 'report':
      return report(round, index, options.title ?? 'Field report', options);
    default:
      console.error('usage: field.mjs assign | policies | entry <index> | check <index> | run <index> | record <index> --job <id> | report <file>');
      process.exit(2);
  }
  return undefined;
}

main().catch((error) => {
  console.error(`error: ${error.message}`);
  process.exit(1);
});
