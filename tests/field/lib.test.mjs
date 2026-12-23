// The field campaign runner's pure part (node --test, in `just test-scripts`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import {
  afterBlock,
  anonymousKey,
  attemptsFromMetrics,
  cookieNames,
  COMMON_DENY,
  consentIn,
  coolingFor,
  crawlRequest,
  dealPersonas,
  domainsFile,
  hostMatches,
  hostOf,
  inWindow,
  jsRegex,
  leaks,
  localTime,
  mayHaveBegun,
  median,
  pagesAllowed,
  parseSites,
  patiently,
  policyDifferences,
  policyEntry,
  redirectHosts,
  RefusedError,
  renderSection,
  renderVoid,
  renderWarmup,
  scrubPrivate,
  sessionIds,
  sessionRequest,
  shuffle,
  siteOf,
  SitesError,
  stopReason,
  toTheHour,
  TRIES,
  vendorHints,
  windowEnd,
} from './lib.mjs';

const PERSONA_A = '01900000-0000-7000-8000-00000000000a';
const PERSONA_B = '01900000-0000-7000-8000-00000000000b';
const PERSONA_C = '01900000-0000-7000-8000-00000000000c';

const round = (sites, extra = {}) =>
  JSON.stringify({
    round: 'm13-test',
    draw_seed: 'a seed for the tests',
    since: '2026-10-24T00:00:00Z',
    sites,
    ...extra,
  });

const SHOP = {
  index: '7',
  domain: 'shop.example',
  seed: 'https://www.shop.example/',
  category: 'retail',
  country: 'FR',
  engine: 'firefox',
  persona: PERSONA_A,
  timezone: 'Europe/Paris',
  names: ['shopbrand'],
};
const NEWS = {
  index: '8',
  domain: 'news.example',
  seed: 'https://news.example/front',
  category: 'news',
  country: 'FR',
  engine: null,
  persona: null,
  timezone: 'Europe/Paris',
};
const CONTROL = {
  index: 'C1',
  domain: 'control.example',
  seed: 'https://www.control.example/',
  category: 'control, no defence',
  country: 'FR',
  timezone: 'Europe/Paris',
  control: true,
  pages: 3,
};

test('a sites file is read with its defaults, and every wrong field is named', () => {
  const parsed = parseSites(round([SHOP, NEWS, CONTROL]));
  assert.equal(parsed.budget.pages_per_day, 12);
  assert.equal(parsed.stops.max_round_bytes, 3_000_000_000);
  assert.deepEqual(parsed.deny, COMMON_DENY);
  const shop = siteOf(parsed, 7);
  assert.equal(shop.pages, 10);
  assert.equal(shop.max_depth, 2);
  assert.deepEqual(shop.window, { from: '09:30', until: '20:00' });
  assert.equal(shop.entry.robots, 'enforce');
  assert.equal(siteOf(parsed, 'C1').entry.robots, 'report');
  assert.throws(() => siteOf(parsed, 9), SitesError);

  const wrong = (site, pattern, extra) => assert.throws(() => parseSites(round([site], extra)), pattern);
  wrong({ ...SHOP, domain: 'Shop.Example' }, /sites\[0\]\.domain/);
  wrong({ ...SHOP, seed: 'https://other.example/' }, /sites\[0\]\.seed/);
  wrong({ ...SHOP, seed: 'ftp://www.shop.example/' }, /sites\[0\]\.seed/);
  wrong({ ...SHOP, country: 'fr' }, /country/);
  wrong({ ...SHOP, engine: 'webkit' }, /engine/);
  wrong({ ...SHOP, persona: 'p_0123456789abcdef' }, /persona/);
  wrong({ ...SHOP, timezone: 'Mars/Olympus' }, /timezone/);
  wrong({ ...SHOP, window: { from: '20:00', until: '09:30' } }, /window/);
  wrong({ ...SHOP, pages: 13 }, /pages/);
  wrong({ ...SHOP, deny: ['(unclosed'] }, /deny\[0\]/);
  wrong({ ...SHOP, entry: { min_level: 2 } }, /min_level/);
  wrong({ ...SHOP, entry: { robots: 'obey' } }, /robots/);
  assert.throws(() => parseSites(round([SHOP, { ...NEWS, persona: PERSONA_A }])), /one persona reads one site/);
  assert.throws(() => parseSites(round([SHOP, { ...SHOP }])), /index.*twice/);
  assert.throws(() => parseSites('{'), /no JSON/);
  // A control may be read by a persona that reads a site of the round.
  assert.doesNotThrow(() => parseSites(round([SHOP, { ...CONTROL, persona: PERSONA_A }])));
});

test('the example sites file is a valid round', () => {
  const example = parseSites(readFileSync(new URL('./sites.example.json', import.meta.url), 'utf8'));
  assert.equal(example.sites.length, 2);
  assert.equal(siteOf(example, 'C1').control, true);
  assert.deepEqual(leaks('## Site 1: DE retail, none seen; key "site-1.example"', example), []);
  assert.deepEqual(leaks('read https://example.org/', example), ['the name "example.org"', 'an address of a page']);
});

test('the deny patterns keep a reader off the pages where people sign in, buy or search', () => {
  const denied = (url) => COMMON_DENY.some((pattern) => jsRegex(pattern).test(url));
  for (const url of [
    'https://www.shop.example/login',
    'https://www.shop.example/de/Anmelden?return=/',
    'https://www.shop.example/mon-compte/commandes',
    'https://www.shop.example/warenkorb',
    'https://www.shop.example/checkout/step-1',
    'https://www.shop.example/suche?q=jacke',
    'https://www.shop.example/catalogue?query=shoes',
    'https://www.shop.example/carrello',
    'https://www.shop.example/wishlist',
  ]) {
    assert.ok(denied(url), url);
  }
  for (const url of [
    'https://www.shop.example/',
    'https://www.shop.example/damen/jacken/',
    'https://www.shop.example/product/blue-coat-42.html',
    'https://www.shop.example/accounting-software-review',
    'https://www.shop.example/carts-and-trolleys/',
  ]) {
    assert.ok(!denied(url), url);
  }
});

test('hosts belong to a site by its registrable domain', () => {
  assert.ok(hostMatches('www.shop.example', 'shop.example'));
  assert.ok(hostMatches('shop.example', 'shop.example'));
  assert.ok(hostMatches('WWW2.Shop.Example.', 'shop.example'));
  assert.ok(!hostMatches('notshop.example', 'shop.example'));
  assert.ok(!hostMatches('shop.example.evil', 'shop.example'));
});

test('the window is the site\'s own daytime, across the change of the clocks', () => {
  const site = siteOf(parseSites(round([SHOP])), 7);
  // 25 October 2026: Paris goes from UTC+2 to UTC+1 at 01:00 UTC.
  assert.deepEqual(localTime(new Date('2026-10-24T07:00:00Z'), 'Europe/Paris'), { date: '2026-10-24', clock: '09:00' });
  assert.deepEqual(localTime(new Date('2026-10-25T08:00:00Z'), 'Europe/Paris'), { date: '2026-10-25', clock: '09:00' });
  assert.ok(!inWindow(site, new Date('2026-10-25T08:00:00Z')));
  assert.ok(inWindow(site, new Date('2026-10-25T08:30:00Z')));
  assert.ok(!inWindow(site, new Date('2026-10-25T19:00:00Z')));
  assert.equal(windowEnd(site, new Date('2026-10-25T12:00:00Z')).toISOString(), '2026-10-25T19:00:00.000Z');
  assert.equal(windowEnd(site, new Date('2026-10-24T12:00:00Z')).toISOString(), '2026-10-24T18:00:00.000Z');
});

test('the budget gives a site one batch a day, its days, its pages and the round\'s', () => {
  const site = siteOf(parseSites(round([SHOP])), 7);
  const budget = parseSites(round([SHOP])).budget;
  const counts = { today: 0, site: 0, days: 0, round: 0 };
  assert.deepEqual(pagesAllowed(site, budget, counts), { pages: 10, reason: null });
  assert.match(pagesAllowed(site, budget, { ...counts, today: 3, days: 1 }).reason, /batch today/);
  // A site's second pass may come the same day; it is no extra day.
  assert.deepEqual(pagesAllowed(site, budget, { ...counts, today: 3, days: 1, site: 3 }, { secondPass: true }), {
    pages: 10,
    reason: null,
  });
  assert.match(pagesAllowed(site, budget, { ...counts, today: 1, days: 3, site: 21 }, { secondPass: true }).reason ?? '', /^$/);
  assert.match(pagesAllowed(site, budget, { ...counts, today: 0, days: 3, site: 21 }, { secondPass: true }).reason, /3 days/);
  assert.match(pagesAllowed(site, budget, { ...counts, days: 3, site: 30 }).reason, /3 days/);
  assert.deepEqual(pagesAllowed(site, budget, { ...counts, days: 2, site: 55 }), { pages: 5, reason: null });
  assert.match(pagesAllowed(site, budget, { ...counts, days: 2, site: 60 }).reason, /60 pages/);
  assert.deepEqual(pagesAllowed(site, budget, { ...counts, round: 596 }), { pages: 4, reason: null });
  assert.match(pagesAllowed(site, budget, { ...counts, round: 600 }).reason, /round/);
});

test('the round stops for a leak, a thin pool, the plan\'s stop, the term\'s share and its own bytes', () => {
  const stops = parseSites(round([SHOP])).stops;
  const pool = (proxies, bandwidth) => ({ proxies: { usable: 20, egress_unsafe: false, ...proxies }, bandwidth });
  assert.equal(stopReason(pool({}, { share: 0.1, stop: false }), 10, stops), null);
  assert.match(stopReason(pool({ egress_unsafe: true }, null), 0, stops), /leak/);
  assert.match(stopReason(pool({ usable: 15 }, null), 0, stops), /15 proxies/);
  assert.match(stopReason(pool({}, { share: 0.1, stop: true }), 0, stops), /stop is in force/);
  assert.match(stopReason(pool({}, { share: 0.5 }), 0, stops), /50\.0 %/);
  assert.match(stopReason(pool({}, null), 3_000_000_000, stops), /3000\.0 MB/);
});

test('a country\'s sites are dealt to its personas by a draw that replays', () => {
  const parsed = parseSites(round([{ ...SHOP, persona: null, engine: null }, NEWS, CONTROL]));
  const personas = [
    { id: PERSONA_C, country: 'FR', engine: 'chromium', claimed_os: 'linux', state: 'active' },
    { id: PERSONA_A, country: 'FR', engine: 'firefox', claimed_os: 'windows', state: 'active' },
    { id: PERSONA_B, country: 'FR', engine: 'firefox', claimed_os: 'macos', state: 'retired' },
    { id: '01900000-0000-7000-8000-00000000000d', country: 'DE', engine: 'chromium', claimed_os: 'linux', state: 'active' },
  ];
  const dealt = dealPersonas(parsed, personas);
  assert.equal(dealt.length, 2);
  assert.deepEqual(new Set(dealt.map((one) => one.persona)), new Set([PERSONA_A, PERSONA_C]));
  assert.deepEqual(dealPersonas(parsed, personas.slice().reverse()), dealt);
  for (const one of dealt) assert.equal(one.engine, personas.find((p) => p.id === one.persona).engine);
  assert.throws(() => dealPersonas(parsed, personas.slice(0, 1)), /2 sites and 1 live personas/);
  assert.deepEqual(shuffle([1, 2, 3, 4, 5], 'x'), shuffle([1, 2, 3, 4, 5], 'x'));
  assert.notDeepEqual(shuffle([1, 2, 3, 4, 5, 6, 7, 8], 'x'), shuffle([1, 2, 3, 4, 5, 6, 7, 8], 'y'));
});

test('the policy entries are written under the shipped mapping, and the preview is compared field by field', () => {
  const parsed = parseSites(round([SHOP, CONTROL]));
  const shop = siteOf(parsed, 7);
  const entry = policyEntry(shop);
  assert.match(entry, /^ {2}"shop\.example": # site 7\n/);
  assert.match(entry, /countries: \[FR\]\n {4}engines: \[firefox\]/);
  assert.match(entry, /robots: enforce/);
  assert.match(entry, /active_hours: enforce/);
  assert.doesNotMatch(policyEntry(siteOf(parsed, 'C1')), /countries/);
  assert.match(policyEntry(shop, { key: 'site-7.example' }), /"site-7\.example"/);
  assert.throws(() => policyEntry({ ...shop, engine: null }), /draw the personas first/);

  const shipped = 'defaults:\n  min_level: 0\ndomains:\n  bot.sannysoft.com: { min_level: 3 }\n';
  const file = domainsFile(shipped, parsed);
  assert.ok(file.startsWith(shipped));
  assert.match(file, /"control\.example": # site C1/);
  assert.equal((file.match(/^domains:/gm) ?? []).length, 1);
  assert.throws(() => domainsFile('domains:\n  a: {}\ndefaults: {}\n', parsed), /does not end/);
  const warmed = parseSites(round([SHOP, CONTROL], { warmup_hosts: ['de.wikipedia.org', 'www.tagesschau.de'] }));
  assert.match(domainsFile(shipped, warmed), /"de\.wikipedia\.org": \{ breaker_threshold: 1000 \} # a warm-up host \(F85\)\n {2}"www\.tagesschau\.de"/);
  assert.equal(parsed.warmup_hosts.length, 0);
  assert.throws(() => parseSites(round([SHOP], { warmup_hosts: ['Not A Host'] })), /warmup_hosts/);
  assert.match(domainsFile('defaults: {}\ndomains: {}\n', parsed), /^domains:\n/m);

  const view = {
    policy: {
      min_level: 3,
      countries: ['FR'],
      engines: ['firefox'],
      pacing: 'human',
      pacing_locked: true,
      behavior_locked: true,
      robots: 'enforce',
      active_hours: 'enforce',
      retries: 2,
      breaker_threshold: 5,
    },
    min_level: 3,
  };
  assert.deepEqual(policyDifferences(shop, view), []);
  assert.deepEqual(policyDifferences(shop, { ...view, policy: { ...view.policy, robots: 'report', engines: ['chromium'] } }), [
    ['robots', 'enforce', 'report'],
    ['engines', ['firefox'], ['chromium']],
  ]);
});

test('a batch is one crawl pinned to its session, at level 3, keeping headers and extraction metadata only', () => {
  const parsed = parseSites(round([{ ...SHOP, deny: ['(?i)/outlet/'] }]));
  const shop = siteOf(parsed, 7);
  const ids = sessionIds(parsed, shop, '2026-10-25');
  assert.equal(ids.length, 24);
  assert.equal(new Set(ids).size, 24);
  assert.equal(ids[0], 'm13-test-s7-20261025-0');
  assert.ok(ids.every((id) => /^[A-Za-z0-9_.-]{1,64}$/.test(id)));
  assert.deepEqual(sessionRequest(shop, ids[0]), {
    id: ids[0],
    domain: 'www.shop.example',
    persona: { countries: ['FR'], engines: ['firefox'] },
  });
  assert.throws(() => sessionRequest({ ...shop, engine: null }, ids[0]), /no engine for its session/);
  const crawl = crawlRequest(parsed, shop, { sessionId: ids[0], pages: 9 });
  assert.equal(crawl.type, 'crawl');
  assert.deepEqual(crawl.seeds, ['https://www.shop.example/']);
  assert.equal(crawl.max_pages, 9);
  assert.equal(crawl.max_depth, 2);
  assert.equal(crawl.use_sitemaps, false);
  assert.equal(crawl.session_id, ids[0]);
  assert.equal(crawl.deny.at(-1), '(?i)/outlet/');
  assert.deepEqual(crawl.defaults, {
    level: 3,
    include: ['headers', 'extract'],
    extract: { markdown: false, links: false },
  });
  assert.deepEqual(crawlRequest(parsed, shop, { sessionId: 'x', pages: 1, include: ['headers', 'dom'] }).defaults, {
    level: 3,
    include: ['headers', 'dom'],
  });
});

test('a block that cools the persona past the day ends the batch; a short one does not', () => {
  const end = new Date('2026-10-25T19:00:00Z');
  const shop = { domain: 'shop.example' };
  const cooling = (...cooldowns) => ({ cooldowns: cooldowns.map(([domain, cooling_until]) => ({ domain, cooling_until })) });
  // What Kage booked decides, jitter and all, not what the policy ships.
  assert.deepEqual(afterBlock(cooling(['shop.example', '2026-10-25T19:00:00Z']), shop, end), { until: end, ends_day: true });
  assert.equal(afterBlock(cooling(['shop.example', '2026-10-25T18:59:59Z']), shop, end).ends_day, false);
  // The latest of the site's hosts counts, and no other site does.
  const both = afterBlock(cooling(['www.shop.example', '2026-10-26T08:00:00Z'], ['shop.example', '2026-10-25T11:00:00Z'], ['workshop.example', '2026-11-01T00:00:00Z']), shop, end);
  assert.deepEqual(both, { until: new Date('2026-10-26T08:00:00Z'), ends_day: true });
  assert.deepEqual(afterBlock(cooling(['workshop.example', '2026-11-01T00:00:00Z']), shop, end), { until: null, ends_day: false });
  // A Kage that does not say is no Kage that says "none".
  assert.throws(() => afterBlock({ state: 'active' }, shop, end), /has no cooldowns/);
  assert.throws(() => afterBlock(cooling(['shop.example', null]), shop, end), /without its end/);
});

test('a persona cools for a site by any host it was sent to there, a control\'s reader by the control\'s', () => {
  const cooling = (list) => ({ cooldowns: list.map(([domain, cooling_until]) => ({ domain, cooling_until })) });
  const at = (site, options, ...list) => coolingFor(cooling(list), site, options);
  const shop = { domain: 'shop.example' };
  const early = '2026-10-26T09:00:00Z';
  const late = '2026-10-26T15:00:00Z';
  assert.deepEqual(at(shop, {}, ['help.shop.example', late], ['shop.example', early]), { host: 'help.shop.example', until: new Date(late) });
  assert.deepEqual(at(shop, {}, ['queue.vendor.test', late]), { host: 'queue.vendor.test', until: new Date(late) });
  assert.equal(at(shop, { spared: ['www.warm.test'] }, ['warm.test', late]), null);
  assert.equal(at(shop, { spared: ['warm.test'], sentTo: ['warm.test'] }, ['warm.test', late]).host, 'warm.test');
  const control = { domain: 'shop.example', control: true };
  assert.equal(at(control, {}, ['another.example', late], ['workshop.example', late]), null);
  assert.equal(at(control, {}, ['www.shop.example', late]).host, 'www.shop.example');
  assert.equal(at(control, { sentTo: ['vendor.test'] }, ['www.vendor.test', late]).host, 'www.vendor.test');
  assert.equal(at(shop, {}), null);
  assert.throws(() => at(shop, {}, ['shop.example', null]), /without its end/);
});

test('a job may be there after a lost answer or a 500, not after a refusal', () => {
  const cut = (code) => Object.assign(new TypeError('fetch failed'), { cause: { code } });
  for (const error of [cut('ECONNRESET'), new DOMException('timeout', 'TimeoutError'), { status: 500 }, { status: 502 }]) assert.equal(mayHaveBegun(error), true);
  for (const error of [cut('ECONNREFUSED'), { status: 503 }, { status: 429 }, { status: 404 }]) assert.equal(mayHaveBegun(error), false);
});

test('an address has the host Kage books it by', () => {
  assert.equal(hostOf('https://Queue.Vendor.test./wall'), 'queue.vendor.test');
  assert.equal(hostOf('not an address'), null);
});

test('a call is not made again once its caller wants it no more', async () => {
  let made = 0;
  let wanted = true;
  const act = () => { made += 1; throw new Error('cut'); };
  const tried = (sleep) => patiently('the call', act, { say: () => {}, sleep, again: () => wanted }).catch((error) => error.message);
  // Given up during the wait, and before it.
  assert.equal(await tried(async () => { wanted = false; }), 'cut');
  assert.equal(made, 1);
  assert.equal(await tried(() => assert.fail('no wait')), 'cut');
  assert.equal(made, 2);
});

test('a call that fails is made again with longer waits, a refused one is not', async () => {
  const outcome = async (failures, error = new Error('fetch failed')) => {
    const waits = [];
    const said = [];
    let calls = 0;
    const act = async () => {
      calls += 1;
      if (calls <= failures) throw error;
      return 'done';
    };
    const options = { say: (text) => said.push(text), sleep: async (ms) => waits.push(ms) };
    const ended = await patiently('the look', act, options).catch((thrown) => thrown);
    return { ended, calls, waits, said };
  };
  const twice = await outcome(2);
  assert.deepEqual([twice.ended, twice.calls, twice.waits], ['done', 3, [2000, 4000]]);
  assert.match(twice.said[0], /the look failed \(fetch failed\); try 2 of 6 follows/);
  const never = await outcome(Infinity);
  assert.match(never.ended.message, /fetch failed/);
  assert.equal(never.calls, TRIES);
  assert.deepEqual(never.waits, [2000, 4000, 8000, 16_000, 32_000]);
  const refused = await outcome(Infinity, new RefusedError('404'));
  assert.ok(refused.ended instanceof RefusedError);
  assert.deepEqual([refused.calls, refused.waits], [1, []]);
});

test('vendors are read from header names, the server and the names of cookies, never their values', () => {
  const headers = [
    { name: 'Server', value: 'AkamaiGHost' },
    { name: 'set-cookie', value: '_abck=[redacted]; Path=/; Secure' },
    { name: 'set-cookie', value: 'datadome=[redacted]; Max-Age=31536000' },
    { name: 'Set-Cookie', value: 'QueueITAccepted-SDFrts345E-V3_x=[redacted]' },
    { name: 'cf-ray', value: '8f00000000000000-FRA' },
    { name: 'set-cookie', value: 'session=[redacted]' },
  ];
  assert.deepEqual(vendorHints(headers), ['akamai', 'cloudflare', 'datadome', 'queue_it']);
  assert.deepEqual(cookieNames(headers), ['QueueITAccepted-SDFrts345E-V3_x', '_abck', 'datadome', 'session']);
  assert.deepEqual(vendorHints([]), []);
  assert.deepEqual(vendorHints(undefined), []);
});

test('the attempts of a site\'s hosts are summed from /metrics', () => {
  const text = [
    '# TYPE kage_attempts_total counter',
    'kage_attempts_total{domain="www.shop.example",level="3",outcome="ok",vendor="akamai"} 7',
    'kage_attempts_total{domain="en.shop.example",level="3",outcome="ok",vendor="akamai"} 2',
    'kage_attempts_total{domain="www.shop.example",level="3",outcome="challenge_failed",vendor="akamai"} 1',
    'kage_attempts_total{domain="notshop.example",level="3",outcome="ok",vendor=""} 5',
    'kage_requests_total{domain="www.shop.example",level="3",outcome="ok",vendor="akamai"} 9',
  ].join('\n');
  assert.deepEqual(attemptsFromMetrics(text, 'shop.example'), [
    { level: '3', outcome: 'ok', vendor: 'akamai', count: 9 },
    { level: '3', outcome: 'challenge_failed', vendor: 'akamai', count: 1 },
  ]);
});

test('private evidence loses addresses, e-mail addresses, phone numbers and tokens, and keeps the rest', () => {
  const scrubbed = scrubPrivate({
    url: 'https://www.shop.example/p/42?token=abc123&color=blue',
    note: 'from 203.0.113.9 and 2001:db8::1, write to jane.doe@example.org or +33 6 12 34 56 78',
    list: ['10.0.0.1', 42, null],
    when: '2026-10-25T10:00:00Z',
    reference: 'Reference #18.2d351ab8.1760000000.a4e16ab',
  });
  assert.equal(scrubbed.url, 'https://www.shop.example/p/42?token=[token]&color=blue');
  assert.equal(scrubbed.note, 'from [address] and [address], write to [email] or [phone]');
  assert.deepEqual(scrubbed.list, ['[address]', 42, null]);
  assert.equal(scrubbed.when, '2026-10-25T10:00:00Z');
  assert.equal(scrubbed.reference, 'Reference #18.2d351ab8.1760000000.a4e16ab');
});

test('a committed text may name no site, no address, no id and no token', () => {
  const parsed = parseSites(round([SHOP, NEWS]));
  assert.deepEqual(leaks('## Site 7: FR retail, akamai\n\n- 10 pages, 9 read; site-7.example', parsed), []);
  const found = (text) => leaks(text, parsed);
  assert.deepEqual(found('the shop.example home page'), ['the name "shop.example"', 'the name "shop"']);
  assert.deepEqual(found('a ShopBrand banner'), ['the name "shopbrand"']);
  assert.deepEqual(found('the news front page'), ['the name "news"']);
  assert.deepEqual(found('a newsletter'), []);
  assert.deepEqual(found('exit 198.51.100.7'), ['an IPv4 address']);
  assert.deepEqual(found('exit 2001:db8:0:0:1:2:3:4'), ['an IPv6 address']);
  for (const text of ['exit 2001:db8::1', 'exit 2001:db8::1:', 'exit [2001:db8::1]:443', 'from fe80::']) assert.deepEqual(found(text), ['an IPv6 address'], text);
  for (const text of ['at 12:30:45', 'kage::serve', 'the :: of a path', 'face: bad']) assert.deepEqual(found(text), [], text);
  assert.deepEqual(found('_2001:db8::1_'), ['an IPv6 address']);
  assert.deepEqual(found('_203.0.113.9_'), ['an IPv4 address']);
  for (const text of ['_ops@corp.test_', 'ops_@corp.test']) assert.deepEqual(found(text), ['an e-mail address'], text);
  assert.deepEqual(found(`s${PERSONA_A}`), ['a long token']);
  assert.deepEqual(found(`_${PERSONA_A}_`), ["an id (a persona's or a request's)"]);
  assert.deepEqual(found('_p_0123456789abcdef_'), ['a persona handle']);
  assert.deepEqual(found('mail ops@corp.example'), ['an e-mail address']);
  assert.deepEqual(found(`persona ${PERSONA_A}`), ["an id (a persona's or a request's)"]);
  assert.deepEqual(found('persona p_0123456789abcdef'), ['a persona handle']);
  assert.deepEqual(found('cookie AbCdEf0123456789AbCdEf0123456789xyz'), ['a long token']);
  assert.deepEqual(found('see https://elsewhere.example/page'), ['an address of a page']);
  assert.deepEqual(leaks('the brand hm', parsed, ['brand']), ['the name "brand"']);
  assert.deepEqual(found('until 2026-10-25T18:25:42.950Z'), ['a time finer than the hour']);
  assert.deepEqual(found('until 2026-10-25T18:00:00Z, on 2026-10-25'), []);
});

test('a host a page was sent to is a name the report may not carry', () => {
  const parsed = parseSites(round([SHOP]));
  const records = [
    {
      pages: [
        { url: 'https://www.shop.example/', final_url: 'https://www.shop.example/', redirected_to: [] },
        { url: 'https://www.shop.example/a', final_url: 'https://www.Parent-Group.test/fr/a', redirected_to: ['https://geo.brand.test/a', 'not an address'] },
      ],
    },
    { pages: [{ url: 'http://203.0.113.9/', final_url: null }] },
  ];
  const hosts = redirectHosts(records);
  assert.deepEqual(hosts, ['geo.brand.test', 'parent-group.test', 'shop.example']);
  const text = 'Decision: keep; it sends readers to parent-group.test.';
  assert.deepEqual(leaks(text, parsed), []);
  assert.deepEqual(leaks(text, parsed, hosts), ['the name "parent-group.test"', 'the name "parent-group"']);
  // Its owner by any host or by name alone, and one the batch never got to.
  assert.deepEqual(leaks('login.brand.test asked; then brand', parsed, hosts), ['the name "brand.test"', 'the name "brand"']);
  assert.deepEqual(leaks('Oddshop sells more', parsed, ['www2.oddshop.co.uk']), ['the name "oddshop"']);
  assert.deepEqual(redirectHosts([{ pages: [], unread: [{ url: 'https://unread.test/' }] }]), ['unread.test']);
  // A name in its own letters, whose host is written in others.
  assert.deepEqual(leaks('Müller asked', parsed, ['www.xn--mller-kva.test']), ['the name "müller"']);
  // However it is written: in words, joined otherwise, accented either way.
  const names = (text, ...sentTo) => leaks(text, parsed, sentTo);
  assert.deepEqual(names('the Parent Group', 'parent-group.test'), ['the name "parent-group"']);
  assert.deepEqual(names('an Odd-Hats page', 'oddhats.test'), ['the name "oddhats"']);
  for (const text of ['M\u00fcller', 'Mu\u0308ller', 'Mueller']) assert.equal(names(text, 'mueller.test', 'xn--mller-kva.test').length > 0, true, text);
  assert.deepEqual(names('Herm\u00e8s', 'www.hermes.test'), ['the name "hermes"']);
  // Under a platform's domain or a country's own, and by a site's own host.
  for (const host of ['oddbrand.platform.test', 'www2.oddbrand.or.at', 'www2.oddbrand.gouv.fr', 'login.oddbrand.co.uk']) assert.deepEqual(names('Oddbrand', host), ['the name "oddbrand"'], host);
  assert.deepEqual(leaks('Shopbrand', { sites: [{ domain: 'www.shopbrand.fr', names: [] }] }), ['the name "shopbrand"']);
  // As its host has it, and with what a name is followed by.
  for (const text of ['at xn--mller-kva.test', 'xn--mller-kva']) assert.notDeepEqual(names(text, 'xn--mller-kva.test'), [], text);
  for (const text of ['Oddhats\u2122', 'Oddhats\u00b2']) assert.deepEqual(names(text, 'oddhats.test'), ['the name "oddhats"'], text);
  assert.deepEqual(leaks('by O-2', { sites: [{ domain: 'site.test', names: ['O-2'] }] }), ['the name "o-2"']);
  for (const [text, host] of [['the NHS', 'help.nhs.uk'], ['at gov.uk', 'www.gov.uk']]) assert.notDeepEqual(names(text, host), [], text);
  assert.deepEqual(names('a Retail page', 'retail.co.uk'), ['the name "retail"']);
  assert.deepEqual(leaks('the shop', { sites: [{ domain: 'shop.brand.test', names: [] }] }), ['the name "shop"']);
  // What a host is for is no name, nor what a report writes of itself.
  assert.deepEqual(names('captcha 2, challenge_passed 1, on 2026-10-25', 'captcha.brand.test', 'challenge.brand.test', '2026.brand.test'), []);
  assert.deepEqual(names('a login wall, by its help page', 'login.brand.test', 'help.brand.test'), []);
  // An owner called by an ordinary word is found in every such word.
  assert.deepEqual(names('## Site 7: FR retail', 'retail.test'), ['the name "retail"']);
  // A host of digits is kept as one, and found.
  const digits = redirectHosts([scrubPrivate({ pages: [{ url: 'https://0800123456.test/x', final_url: null }] })]);
  assert.deepEqual(names('it is 0800123456', ...digits), ['the name "0800123456"']);
  // Kage is this program, whoever has a host of that name.
  assert.deepEqual(names("Kage's verdicts", 'fixture.kage.test'), []);
  // A vendor is named on purpose.
  assert.deepEqual(leaks('Blocked by datadome.', parsed, ['geo.datadome.co']), []);
});

test('a control has the same anonymous key everywhere', () => {
  const parsed = parseSites(round([SHOP, CONTROL]));
  assert.equal(anonymousKey(siteOf(parsed, 7)), 'site-7.example');
  assert.equal(anonymousKey(siteOf(parsed, 'C1')), 'site-c1.example');
});

test('a moment is told to the hour, however fine it was', () => {
  assert.equal(toTheHour('at 2026-10-25T18:25:42.950Z and 2026-10-25T09:59Z'), 'at 2026-10-25T18:00Z and 2026-10-25T09:00Z');
  assert.equal(toTheHour('on 2026-10-25'), 'on 2026-10-25');
});

test('a site\'s section says what was read, how, and what blocked it, and leaks nothing', () => {
  const parsed = parseSites(round([SHOP]));
  const shop = siteOf(parsed, 7);
  const page = (outcome, extra = {}) => ({
    outcome,
    reached: 'click',
    scroll_ended_by: 'patience',
    total_ms: 40_000,
    word_count: 300,
    vendors: ['akamai'],
    ...extra,
  });
  const before = {
    date: '2026-10-25',
    persona: { engine: 'firefox', country: 'FR', claimed_os: 'windows' },
    rates: [
      { level: 3, engine: 'firefox', outcome: 'ok', attempts: 3, percent: 75 },
      { level: 3, engine: 'firefox', outcome: 'challenge_failed', attempts: 1, percent: 25 },
    ],
    pages: [page('ok', { reached: 'typed' }), page('ok'), page('ok'), page('challenge_failed', { scroll_ended_by: null, word_count: 12 })],
    blocks: [{ vendor: 'akamai', type: 'bot_manager_challenge' }],
    metrics: [{ level: '3', outcome: 'ok', vendor: 'akamai', count: 3 }],
    skipped: { robots_denied: 2, hidden: 0 },
    robots: 'fetched by the scout, 4 allowed, 0 disallowed',
    ended: 'cancelled after a block that cools the persona past the day',
    pacing: 'human (locked)',
    bytes: 8_000_000,
    decision: 'pass 2: one change, to be approved',
  };
  const section = renderSection(shop, [before]);
  assert.match(section, /^## Site 7: FR retail, akamai\n/);
  assert.match(section, /one Firefox persona in FR claiming Windows/);
  assert.match(section, /blocks: akamai bot_manager_challenge 1/);
  assert.match(section, /\| 3 \| firefox \| challenge_failed \| 1 \| 25\.0 \|/);
  assert.match(section, /4 pages asked, 3 read; reached: click 3, typed 1/);
  assert.match(section, /skipped: robots_denied 2/);
  assert.match(section, /Change: none/);
  assert.match(section, /8\.0 MB \(2\.0 MB a page\)/);
  assert.deepEqual(leaks(section, parsed), []);

  const timed = renderSection(shop, [{ ...before, ended: 'cancelled by the runner: the persona cools until 2026-10-25T18:25:42.950Z' }]);
  assert.match(timed, /cools until 2026-10-25T18:00Z/);
  assert.deepEqual(leaks(timed, parsed), []);
  const looked = (pages) => renderSection(shop, [{ ...before, pages }]);
  assert.match(looked([page('ok', { consent: 'onetrust' }), page('ok', { consent: null }), page('ok', { consent_unread: 'the document is gone' })]), /consent dialog: none 1, onetrust 1 of 2 documents, 1 not read;/);
  assert.match(looked([page('ok', { consent_unread: 'the document is gone' })]), /consent dialog: not read \(1 documents were gone\);/);
  assert.match(looked([page('ok')]), /consent dialog: not looked at/);
  const quiet = { ...before, blocks: [], pages: before.pages.map((p) => ({ ...p, vendors: [] })), metrics: [{ level: '3', outcome: 'ok', vendor: 'none', count: 4 }] };
  assert.match(renderSection(shop, [quiet]), /^## Site 7: FR retail, none seen\n/);
  assert.match(renderSection({ ...shop, control: true }, [quiet]), /a reader of a site of the round that day/);

  const after = { ...before, date: '2026-10-27', change: 'pacing `patient`', rates: before.rates.slice(0, 1), blocks: [], decision: 'keep' };
  const both = renderSection(shop, [before, after]);
  assert.match(both, /Change: pacing `patient`/);
  assert.match(both, /\*\*After\*\* \(pass 2, 2026-10-27\)/);
  assert.match(both, /Decision: keep/);
});

test('the warm-up section counts visits made and skipped per site, and never shows a verdict', () => {
  const parsed = parseSites(round([SHOP, CONTROL]));
  const rows = [
    { id: PERSONA_A, engine: 'firefox', country: 'FR', made: 3, skipped: 1, warmed_at: '2026-10-24T21:37:12Z' },
    { id: PERSONA_B, engine: 'chromium', country: 'FR', made: 2, skipped: 0, warmed_at: null },
  ];
  const text = renderWarmup(parsed, rows, { 7: '2026-10-25T09:41:00Z' });
  assert.match(text, /^## Warm-up \(F85\)\n/);
  assert.match(text, /\| 7 \| firefox \| FR \| 3 \| 1 \| 2026-10-24T21:00Z \| yes \|/);
  assert.match(text, /In all 5 warm-up visits made and 1 skipped by 2 personas/);
  assert.doesNotMatch(text, /soft_block/);
  assert.deepEqual(leaks(text, parsed), []);
  assert.match(renderWarmup(parsed, rows, { 7: '2026-10-24T20:00:00Z' }), /\| 7 \| .* \| no \|/);
});

test('a consent dialog is named by its platform, or found by its container and its answer', () => {
  assert.equal(consentIn('<div id="onetrust-banner-sdk" class="otFlat">'), 'onetrust');
  assert.equal(consentIn('<div id="usercentrics-root"></div>'), 'usercentrics');
  assert.equal(consentIn('<script src="https://sdk.privacy-center.org/loader.js"></script>'), 'didomi');
  assert.equal(consentIn('<div class="message-container sp_message_container_1234">'), 'sourcepoint');
  assert.equal(consentIn('<div id="CybotCookiebotDialog">'), 'cookiebot');
  assert.equal(consentIn('<div class="qc-cmp2-container">'), 'quantcast');
  assert.equal(consentIn('<div class="cookie-layer"><button>Alle akzeptieren</button></div>'), 'unnamed');
  assert.equal(consentIn('<div class="cookie-recipe">Oatmeal cookies</div>'), null);
  assert.equal(consentIn('<main><p>An article.</p></main>'), null);
  assert.equal(consentIn(null), null);
});

test('an unnamed consent dialog is a container with its own answer inside it', () => {
  const dialogs = [
    '<section id="cookieConsent"><p>We use cookies.</p><a href="#" role="button">Accept all</a></section>',
    '<div class="gdpr overlay"><div><p>Bonjour</p></div><button><span>Tout</span> <span>accepter</span></button></div>',
    '<aside class="privacy-banner"><input type="submit" value="I agree"></aside>',
    '<dialog class="js-consent"><button aria-label="Ablehnen">×</button></dialog>',
    '<div id="cookiebanner"><button>J’accepte</button></div>',
    '<div id="COOKIE_BANNER"><button>J&#39;accepte</button></div>',
    '<div class="cookielaw-banner"><button>OK, tout accepter</button></div>',
    '<div class="has-cookie-consent"><main>Text</main><div class="cookie-notice"><button>Accept</button></div></div>',
    '<div class="cookie-bar"><button>Alle Cookies akzeptieren</button></div>',
  ];
  for (const html of dialogs) assert.equal(consentIn(`<body>${html}</body>`), 'unnamed', html);
  const none = [
    // The two words stand in the page, with nothing between them.
    '<a class="cookie-settings" href="/c">Cookies</a><p>You agree to our terms. We accept cards.</p><button>Accept order</button>',
    '<body class="no-cookie-consent"><form><button>Accept</button></form></body>',
    '<div id="app" class="has-cookie-consent page"><main>Text</main><button>Accept invitation</button></div>',
    '<link id="cookie-notice-front-css"><button>Accept invitation</button>',
    '<img class="cookie-icon"><button>Accept invitation</button>',
    '<input type="hidden" id="consent-token"><button>Agree and post</button>',
    '<svg class="cookie-icon"/><button>Accept invitation</button>',
    '<div class="cookies-recipes"><button>Agree with this review</button></div><div class="cookiecutter"><button>Accept</button></div>',
    '<div class="consent-note">By reading on you agree. <a href="/terms">Terms</a></div>',
    '<div class="cookie-note"><a href="/more">Read what you accept with cookies</a></div>',
    '<script>const t = \'<div class="cookie-banner"><button>Accept</button></div>\';</script>',
    '<!-- <div class="cookie-banner"><button>Accept</button></div> -->',
    '<template><div class="cookie-banner"><button>Accept</button></div></template>',
  ];
  for (const html of none) assert.equal(consentIn(html), null, html);
  // A page's size costs no more than its size: nested names are read once.
  const deep = `${'<div class="cookie-x">'.repeat(20_000)}${'</div>'.repeat(20_000)}`;
  const began = performance.now();
  assert.equal(consentIn(deep), null);
  assert.ok(performance.now() - began < 10_000);
});

test('a batch set aside is shown under its own heading, with why, and leaks nothing', () => {
  const parsed = parseSites(round([SHOP]));
  const text = renderVoid(siteOf(parsed, 7), {
    date: '2026-10-25',
    pages: [{ outcome: 'soft_block' }],
    ended: 'failed (completed) at 2026-10-25T10:01:47.123Z',
    void: { reason: 'a false positive of Kage, a blank page that was not one' },
  });
  assert.match(text, /^### Site 7: a batch set aside \(2026-10-25\)\n/);
  assert.match(text, /1 pages asked, 0 read; ended: failed \(completed\) at 2026-10-25T10:00Z\./);
  assert.match(text, /Why it does not count: a false positive of Kage/);
  assert.deepEqual(leaks(text, parsed), []);
});

test('a median is the lower middle and ignores what is no number', () => {
  assert.equal(median([3, 1, 2]), 2);
  assert.equal(median([4, 1, 3, 2]), 2);
  assert.equal(median([null, 5, Number.NaN]), 5);
  assert.equal(median([]), null);
});
