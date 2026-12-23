/**
 * Records what the pinned Camoufox asks for when a page's assets are in its
 * HTTP cache (F26 of docs/02-plan.md): which assets it asks for again on a
 * second visit, after a restart of the browser on the same profile and once
 * more, and with which validators.
 *
 *   node dist/testing/capture-cache-bin.js --out <file>
 *
 * `scripts/capture-browser-cache.sh` calls it. The site is a server of this
 * process on loopback, reached through the test proxy that relays nothing
 * else; `kage-http`'s cache is replayed against the file.
 */
import { mkdtempSync, writeFileSync } from 'node:fs';
import http2 from 'node:http2';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

import { startTestProxy } from '@kage/engine-core/testing';

import { captureBrowser, certificate } from './capture-site.js';

/** Two hosts: only on the second do the page's address and cookie change. */
const HOSTS = ['steady.kage.test', 'moving.kage.test'] as const;
const DAY = 86_400;

/** The headers of a response, `$date-<seconds>` standing for a time that long ago. */
type Answer = Readonly<Record<string, string>>;

interface Case {
  /** Of every answer that is no `304`; 200 when absent. */
  readonly status?: number;
  readonly answer: Answer;
  /** What a `304` carries besides; the answer's own headers when absent. */
  readonly unchanged?: Answer;
  /** What the second visit is answered instead, whatever it asked with. */
  readonly second?: { readonly status: number; readonly answer: Answer };
}

/** The same in every answer: a `304` that names another date drops the entry. */
const MODIFIED = new Date(Date.now() - 200 * DAY * 1000).toUTCString();

const VALIDATORS: Readonly<Record<string, Answer>> = {
  etag: { etag: '"e-1"' },
  modified: { 'last-modified': MODIFIED },
  both: { etag: '"e-1"', 'last-modified': MODIFIED },
};

const CASES: Record<string, Case> = {
  // Always asked for: what an ordinary request of this visit looks like.
  control: { answer: { 'cache-control': 'no-store' } },
  no_store_etag: { answer: { 'cache-control': 'no-store, max-age=86400', etag: '"e-1"' } },
  no_cache_etag: { answer: { 'cache-control': 'no-cache, max-age=86400', etag: '"e-1"' } },
  pragma_beside: {
    answer: { pragma: 'no-cache', etag: '"e-1"', 'cache-control': 'max-age=86400' },
  },
  expires_zero: { answer: { expires: '0', 'last-modified': MODIFIED } },
  pragma_etag: { answer: { pragma: 'no-cache', etag: '"e-1"', expires: '$date+86400' } },
  nothing: { answer: {} },
  etag_only: { answer: { etag: '"e-1"' } },
  fresh: { answer: { 'cache-control': 'max-age=86400' } },
  stale_both: { answer: { ...VALIDATORS['both'], 'cache-control': 'max-age=1' } },
  stale_bare: { answer: { 'cache-control': 'max-age=1' } },
  stale_immutable: { answer: { 'cache-control': 'max-age=1, immutable', etag: '"e-1"' } },
  immutable_alone: { answer: { 'cache-control': 'immutable', etag: '"e-1"' } },
  // The tenth of the age: capped at a day, at a week, or not at all?
  tenth_2_days_in: {
    answer: { date: `$date-${String(2 * DAY)}`, 'last-modified': MODIFIED },
  },
  tenth_8_days_in: {
    answer: { date: `$date-${String(8 * DAY)}`, 'last-modified': MODIFIED },
  },
  // How old the response already was when it came.
  date_too_old: {
    answer: { date: '$date-7200', 'cache-control': 'max-age=3600', etag: '"e-1"' },
  },
  age_too_old: { answer: { age: '7200', 'cache-control': 'max-age=3600', etag: '"e-1"' } },
  age_young: { answer: { age: '1800', 'cache-control': 'max-age=3600', etag: '"e-1"' } },
  expires_by_date: {
    answer: { date: '$date-7200', expires: '$date-3600', etag: '"e-1"' },
  },
  expires_later: { answer: { expires: '$date+86400', etag: '"e-1"' } },
  expires_past_modified: {
    answer: { expires: '$date-3600', 'last-modified': MODIFIED },
  },
  swr: {
    answer: { 'cache-control': 'max-age=1, stale-while-revalidate=86400', etag: '"e-1"' },
  },
  // What a 304 changes.
  renewed_etag: {
    answer: { 'cache-control': 'max-age=1', etag: '"e-1"' },
    unchanged: { 'cache-control': 'max-age=1', etag: '"e-2"' },
  },
  renewed_life: {
    answer: { 'cache-control': 'max-age=1', etag: '"e-1"' },
    unchanged: { 'cache-control': 'max-age=86400' },
  },
  // Nothing but its date: what the stored response said holds on.
  renewed_silent: {
    answer: { date: '$date-7200', 'cache-control': 'max-age=3600', etag: '"e-1"' },
    unchanged: {},
  },
  renewed_modified: {
    answer: { ...VALIDATORS['both'], 'cache-control': 'max-age=1' },
    unchanged: { 'last-modified': `$date-${String(DAY)}`, 'cache-control': 'max-age=1' },
  },
  renewed_vary: {
    answer: { 'cache-control': 'max-age=1', etag: '"e-1"' },
    unchanged: { 'cache-control': 'max-age=86400', vary: 'Cookie' },
  },
};
// An answer in between that is neither the asset nor a `304`.
const TURNS: readonly (readonly [string, number, Answer])[] = [
  ['404', 404, {}],
  ['404_etag', 404, { etag: '"e-9"', 'cache-control': 'max-age=86400' }],
  ['410', 410, {}],
  ['403', 403, {}],
  ['500', 500, {}],
  ['503', 503, { 'retry-after': '1' }],
  ['302', 302, { location: '/landing.js' }],
  ['301', 301, { location: '/landing.js' }],
];
for (const [name, status, answer] of TURNS) {
  CASES[`then_${name}`] = {
    answer: { 'cache-control': 'max-age=1', etag: '"e-1"' },
    second: { status, answer },
  };
}
// A `410` is kept: for how long, by what it says itself? Once in place of an
// asset the browser had, once as the first answer of all.
const GONE: Record<string, Answer> = {
  bare: {},
  etag: { etag: '"e-9"' },
  modified: { 'last-modified': MODIFIED },
  // Eight days old: past the week that a `Last-Modified` alone gives.
  modified_8_days_in: { date: `$date-${String(8 * DAY)}`, 'last-modified': MODIFIED },
  bare_8_days_in: { date: `$date-${String(8 * DAY)}` },
  max_age_too_old: { age: '7200', 'cache-control': 'max-age=3600' },
  max_age: { 'cache-control': 'max-age=86400' },
  max_age_over: { 'cache-control': 'max-age=1' },
  max_age_over_etag: { 'cache-control': 'max-age=1', etag: '"e-9"' },
  expires_later: { expires: '$date+86400' },
  expires_past: { expires: '$date-3600' },
  expires_past_etag: { expires: '$date-3600', etag: '"e-9"' },
  no_cache_etag: { 'cache-control': 'no-cache', etag: '"e-9"' },
  pragma: { pragma: 'no-cache' },
  no_store: { 'cache-control': 'no-store' },
  public: { 'cache-control': 'public' },
  vary_cookie: { vary: 'Cookie' },
  vary_cookie_etag: { vary: 'Cookie', etag: '"e-9"' },
  vary_star: { vary: '*' },
};
for (const [name, answer] of Object.entries(GONE)) {
  CASES[`gone_${name}`] = { status: 410, answer };
  CASES[`then_gone_${name}`] = {
    answer: { 'cache-control': 'max-age=1', etag: '"e-1"' },
    second: { status: 410, answer },
  };
}
for (const vary of ['*', 'Cookie', 'Accept-Encoding', 'Origin', 'User-Agent, Cookie']) {
  const name = vary
    .toLowerCase()
    .replace('*', 'star')
    .replace(/[^a-z]+/g, '_');
  for (const [kind, validator] of Object.entries(VALIDATORS)) {
    CASES[`vary_${name}_${kind}`] = {
      answer: { ...validator, vary, 'cache-control': 'max-age=86400' },
    };
  }
  CASES[`vary_${name}_bare`] = { answer: { vary, 'cache-control': 'max-age=86400' } };
}
// Every other header of the request, fresh and with an `ETag`: asked again
// where the browser does not compare it as it was sent.
for (const vary of [
  ...['Accept', 'Accept-Language', 'User-Agent', 'Referer', 'Host', 'Connection', 'TE'],
  ...[
    'Sec-Fetch-Dest',
    'Sec-Fetch-Mode',
    'Sec-Fetch-Site',
    'Priority',
    'Upgrade-Insecure-Requests',
  ],
  ...['If-None-Match', 'X-Requested-With', 'Accept-Encoding, *'],
]) {
  const name = vary
    .toLowerCase()
    .replace('*', 'star')
    .replace(/[^a-z]+/g, '_');
  CASES[`vary_${name}`] = {
    answer: { etag: '"e-1"', vary, 'cache-control': 'max-age=86400' },
  };
}
CASES['vary_cookie_stale'] = {
  answer: { ...VALIDATORS['both'], vary: 'Cookie', 'cache-control': 'max-age=1' },
};

type Line = readonly [string, string];

interface Exchange {
  readonly host: string;
  readonly asset: string;
  readonly at: string;
  readonly request: readonly Line[];
  readonly status: number;
  readonly response: Answer;
}

/** One visit: when it was, and every request for an asset it made. */
interface Visit {
  readonly name: string;
  readonly at: string;
  readonly exchanges: Exchange[];
}

/**
 * The capture as it is kept: per visit the headers of an ordinary request
 * for an asset, and per asset what each of its requests carried otherwise, or
 * `null` for a visit that did not ask.
 */
function summary() {
  const isPath = ([name]: Line) => name === ':path';
  const ordinary = (visit: Visit, host: string) =>
    (
      visit.exchanges.find((entry) => entry.host === host && entry.asset === 'control')?.request ??
      []
    ).filter((line) => !isPath(line));
  return {
    visits: visits.map((visit) => ({
      name: visit.name,
      at: visit.at,
      requests: Object.fromEntries(HOSTS.map((host) => [host, ordinary(visit, host)])),
    })),
    assets: HOSTS.flatMap((host) =>
      Object.keys(CASES).map((asset) => ({
        host,
        asset,
        visits: visits.map((visit) => {
          const made = visit.exchanges.filter(
            (entry) => entry.host === host && entry.asset === asset,
          );
          const [entry] = made;
          if (entry === undefined) {
            return null;
          }
          const usual = ordinary(visit, host);
          const same = (one: Line, other: Line) => one[0] === other[0] && one[1] === other[1];
          const added = entry.request.filter(
            (line) => !isPath(line) && !usual.some((known) => same(known, line)),
          );
          const names = (lines: readonly Line[]) => lines.map(([name]) => name).join();
          const kept = entry.request.filter(([name]) => usual.some((known) => known[0] === name));
          if (names(kept) !== names(usual)) {
            throw new Error(
              `${visit.name}: ${asset} was not asked for as an ordinary asset is: ${JSON.stringify(entry)}`,
            );
          }
          // A page asks once more for a script its preload did not get.
          const again = made.length > 1 ? { asked_again: made.length - 1 } : {};
          const { at, status, response } = entry;
          return { at, added, status, response, ...again };
        }),
      })),
    ),
  };
}

const filled = (answer: Answer, now: number): Answer =>
  Object.fromEntries(
    Object.entries(answer).map(([name, value]) => [
      name,
      value.replace(/^\$date([+-]\d+)$/, (_, offset: string) =>
        new Date(now + Number(offset) * 1000).toUTCString(),
      ),
    ]),
  );

const outFile = process.argv[process.argv.indexOf('--out') + 1];
if (!process.argv.includes('--out') || outFile === undefined) {
  throw new Error('missing --out');
}
const root = mkdtempSync(path.join(tmpdir(), 'kage-capture-cache-'));
const tls = await certificate(root, HOSTS);
const visits: Visit[] = [];
let cookie = 0;

const markup = (() => {
  const names = Object.keys(CASES);
  const scripts = names.map((name) => `<script src="/${name}.js"></script>`);
  return `<!doctype html><html><head><title>assets</title>${scripts.join('')}</head><body>ok</body></html>`;
})();

const server = http2.createSecureServer({ key: tls.key, cert: tls.cert, allowHTTP1: true });
server.on('request', (request, response) => {
  const host = String(request.headers[':authority'] ?? request.headers.host).split(':')[0] ?? '';
  const file = request.url.slice(1).replace(/\?.*$/, '');
  const name = file.replace(/\.js$/, '');
  const asset = CASES[name];
  if (name === 'landing') {
    response.writeHead(200, { 'content-type': 'text/javascript', 'cache-control': 'no-store' });
    response.end('window.landed=1;');
    return;
  }
  if (asset === undefined) {
    if (file !== 'page') {
      response.writeHead(404).end();
      return;
    }
    response.writeHead(200, {
      'content-type': 'text/html',
      'cache-control': 'no-store',
      'set-cookie': `visit=${host === HOSTS[1] ? String(cookie) : 'same'}; Max-Age=86400; Secure`,
    });
    response.end(markup);
    return;
  }
  const lines: [string, string][] = [];
  for (let at = 0; at < request.rawHeaders.length; at += 2) {
    lines.push([request.rawHeaders[at] ?? '', request.rawHeaders[at + 1] ?? '']);
  }
  const conditional =
    request.headers['if-none-match'] !== undefined ||
    request.headers['if-modified-since'] !== undefined;
  const now = Date.now();
  const second = visits.length === 2 ? asset.second : undefined;
  const headers = {
    date: new Date(now).toUTCString(),
    ...filled(
      second?.answer ?? (conditional ? (asset.unchanged ?? asset.answer) : asset.answer),
      now,
    ),
  };
  visits.at(-1)?.exchanges.push({
    host,
    asset: name,
    at: new Date(now).toISOString(),
    request: lines,
    status: second?.status ?? (conditional ? 304 : (asset.status ?? 200)),
    response: headers,
  });
  if (second !== undefined || conditional) {
    response.writeHead(second?.status ?? 304, headers).end();
    return;
  }
  response.writeHead(asset.status ?? 200, {
    ...headers,
    'content-type': 'text/javascript',
  });
  response.end('window.loaded=1;');
});
await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
const port = (server.address() as AddressInfo).port;
const proxy = await startTestProxy({
  httpPort: 1,
  tunnels: Object.fromEntries(HOSTS.map((host) => [`${host}:443`, port])),
});
const browser = await captureBrowser(root, tls.ca, proxy);

const session = (names: readonly string[]) =>
  browser.session(async (open) => {
    for (const name of names) {
      cookie += 1;
      visits.push({ name, at: new Date().toISOString(), exchanges: [] });
      for (const host of HOSTS) {
        await open(`https://${host}/page${host === HOSTS[1] ? `?visit=${String(cookie)}` : ''}`);
      }
      // Longer than `max-age=1`, and than Firefox waits to write an entry.
      await sleep(7_000);
    }
  });
try {
  await session(['first', 'same_session']);
  await session(['after_restart', 'once_more']);
} finally {
  await browser.close();
  await proxy.stop();
  server.close();
}
writeFileSync(
  outFile,
  `${JSON.stringify({ engine: 'firefox', browser_version: browser.version(), recorded: new Date().toISOString().slice(0, 10), os: 'windows', ...summary() }, null, 1)}\n`,
);
