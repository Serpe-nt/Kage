/**
 * Records what the pinned Camoufox sends when a page's script asks for
 * something with headers of its own (F32 of docs/02-plan.md): the CORS
 * preflight and the request after it, the headers of both in their order, the
 * connection each took, when a preflight is spared, and what the page got.
 *
 *   node dist/testing/capture-preflight-bin.js --out <file>
 *
 * `scripts/capture-browser-preflight.sh` calls it. The sites are servers of
 * this process on loopback, reached through the test proxy that relays
 * nothing else; `kage-http` is compared with the file.
 */
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import http, { type IncomingMessage, type ServerResponse } from 'node:http';
import http2, { type Http2ServerRequest, type Http2ServerResponse } from 'node:http2';
import https from 'node:https';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { startTestProxy } from '@kage/engine-core/testing';

import { captureBrowser, certificate } from './capture-site.js';

type Line = readonly [string, string];
type Answer = Readonly<Record<string, string | readonly string[]>>;

/** One call of the page's script. */
interface Step {
  readonly headers?: readonly Line[];
  readonly method?: string;
  readonly body?: string;
  readonly api?: 'fetch' | 'xhr';
  /** Added to the case's address: a path of its own, or a query. */
  readonly at?: string;
  /** Milliseconds before the call. */
  readonly wait?: number;
}

interface Case {
  /** The origin of the page that asks, and of what it asks for. */
  readonly page: string;
  readonly target: string;
  readonly steps: readonly Step[];
  /** What the preflight is answered; the default allows what it asks for. */
  readonly preflight?: { readonly status?: number; readonly headers?: Answer };
  /** What the request itself is answered besides or instead. */
  readonly answer?: { readonly status?: number; readonly headers?: Answer };
  /** Where the address it was sent on to sends it once more. */
  readonly onward?: string;
}

const PAGE = 'https://www.kage.test';
const SITE = 'https://api.kage.test';
const CROSS = 'https://api.other.test';
const CROSS_H1 = 'https://h1.other.test';
const THIRD = 'https://api.third.test';
const PLAIN = 'http://www.plain.test';
const PLAIN_CROSS = 'http://api.other.test';
/** The first page's own host without TLS. */
const PLAIN_SELF = 'http://www.kage.test';
/** Another page that asks for what the first one asked for. */
const NEIGHBOUR = 'https://shop.kage.test';

const JSON_BODY = '{"a":1}';
const XRW: Line = ['X-Requested-With', 'XMLHttpRequest'];
const AUTH: Line = ['Authorization', 'Bearer capture'];
const JSON_TYPE: Line = ['Content-Type', 'application/json'];

/** What a script sets, by itself: asked for from every kind of origin. */
const SETS: Readonly<Record<string, Step>> = {
  none: {},
  xrw: { headers: [XRW] },
  auth: { headers: [AUTH] },
  accept: { headers: [['Accept', 'application/json']] },
  accept_unsafe: { headers: [['Accept', 'application/json;v="1"']] },
  accept_long: { headers: [['Accept', `application/${'j'.repeat(120)}`]] },
  json: { headers: [JSON_TYPE], method: 'POST', body: JSON_BODY },
  text: { headers: [['Content-Type', 'text/plain']], method: 'POST', body: 'a' },
  post_empty: { headers: [XRW], method: 'POST' },
  head: { headers: [XRW], method: 'HEAD' },
  many: {
    headers: [['X-Zeta', 'z'], AUTH, XRW, ['Accept', 'text/x-a'], JSON_TYPE, ['x-alpha', 'a']],
    method: 'POST',
    body: JSON_BODY,
  },
  many_reversed: {
    headers: [['x-alpha', 'a'], JSON_TYPE, ['Accept', 'text/x-a'], XRW, AUTH, ['X-Zeta', 'z']],
    method: 'POST',
    body: JSON_BODY,
  },
  get_type: { headers: [JSON_TYPE, XRW] },
  spelled: {
    headers: [
      ['x-lower', '1'],
      ['X-UPPER', '2'],
      ['x-Mixed-case', '3'],
    ],
  },
  no_cache: {
    headers: [
      ['Cache-Control', 'no-cache'],
      ['Pragma', 'no-cache'],
    ],
  },
  if_none_match: { headers: [['If-None-Match', '"x"']] },
  if_modified: { headers: [['If-Modified-Since', 'Mon, 05 Oct 2026 08:00:00 GMT']] },
  if_match: { headers: [['If-Match', '"x"']] },
  if_unmodified: { headers: [['If-Unmodified-Since', 'Mon, 05 Oct 2026 08:00:00 GMT']] },
  if_range: { headers: [['If-Range', '"x"']] },
  range: { headers: [['Range', 'bytes=0-1']] },
  range_open: { headers: [['Range', 'bytes=5-']] },
  range_suffix: { headers: [['Range', 'bytes=-5']] },
  range_two: { headers: [['Range', 'bytes=0-1,3-4']] },
  range_reversed: { headers: [['Range', 'bytes=4-1']] },
  range_spaced: { headers: [['Range', 'bytes= 0-1']] },
  language: { headers: [['Content-Language', 'de']] },
  language_odd: { headers: [['Content-Language', 'de_DE']] },
  type_parameter: {
    headers: [['Content-Type', 'text/plain;charset="utf-8"']],
    method: 'POST',
    body: 'a',
  },
  type_unsafe: {
    headers: [['Content-Type', 'text/plain;a="(b)"']],
    method: 'POST',
    body: 'a',
  },
  type_form: {
    headers: [['Content-Type', 'Application/X-WWW-Form-Urlencoded; charset=UTF-8']],
    method: 'POST',
    body: 'a=1',
  },
  type_empty: { headers: [['Content-Type', '']], method: 'POST', body: 'a' },
  blank: { headers: [JSON_TYPE], method: 'POST', body: '' },
  type_charset: {
    headers: [['Content-Type', 'text/plain;charset=utf-8']],
    method: 'POST',
    body: 'a',
  },
  json_charset: {
    headers: [['Content-Type', 'application/json; charset=iso-8859-1']],
    method: 'POST',
    body: JSON_BODY,
  },
  range_long: { headers: [['Range', `bytes=${'0'.repeat(130)}-1`]] },
  range_bad: { headers: [['Range', 'lines=0-1']] },
  empty_value: { headers: [['X-Empty', '']] },
  tab_accept: { headers: [['Accept', 'text/x-a\t,text/x-b']] },
  // Two that change the request, and names the browser sets itself.
  if_none_match_cached: {
    headers: [
      ['If-None-Match', '"x"'],
      ['Cache-Control', 'max-age=0'],
    ],
  },
  range_if_range: {
    headers: [
      ['Range', 'bytes=0-1'],
      ['If-Range', '"x"'],
    ],
  },
  cache_control: { headers: [['Cache-Control', 'max-age=0']] },
  pragma: { headers: [['Pragma', 'no-cache']] },
  if_none_match_xrw: { headers: [['If-None-Match', '"x"'], XRW] },
  if_two: {
    headers: [
      ['If-Modified-Since', 'Mon, 05 Oct 2026 08:00:00 GMT'],
      ['If-None-Match', '"x"'],
    ],
  },
  if_none_match_range: {
    headers: [
      ['Range', 'bytes=0-1'],
      ['If-None-Match', '"x"'],
    ],
  },
  if_none_match_json: {
    headers: [['If-None-Match', '"x"'], JSON_TYPE],
    method: 'POST',
    body: JSON_BODY,
  },
  range_xrw: { headers: [XRW, ['Range', 'bytes=0-1']] },
  spelled_known: {
    headers: [
      ['accept', 'text/x-a'],
      ['content-type', 'application/json'],
    ],
    method: 'POST',
    body: JSON_BODY,
  },
  csrf: {
    headers: [
      ['X-CSRF-Token', 't'],
      ['X-Api-Key', 'k'],
    ],
  },
};

/** The methods besides GET, each with what it needs. */
const OTHER_METHODS: Readonly<Record<string, Step>> = {
  head: { method: 'HEAD' },
  post_empty: { method: 'POST' },
  post: { headers: [['Content-Type', 'text/plain']], method: 'POST', body: 'a' },
};
const METHODS: Readonly<Record<string, Step>> = { get: {}, ...OTHER_METHODS };
/** What the browser may answer with headers of its own, asked by each. */
const CHANGING: readonly string[] = [
  ...['if_none_match', 'if_modified', 'if_match', 'if_unmodified', 'if_range', 'range'],
  ...['range_if_range', 'no_cache', 'if_none_match_cached', 'language', 'get_type', 'accept'],
];
const by = (method: string, name: string): Step => ({
  ...METHODS[method],
  headers: [...(METHODS[method]?.headers ?? []), ...(SETS[name]?.headers ?? [])],
});

const ORIGINS: Readonly<Record<string, readonly [string, string]>> = {
  own: [PAGE, PAGE],
  site: [PAGE, SITE],
  cross: [PAGE, CROSS],
  cross_h1: [PAGE, CROSS_H1],
  plain_own: [PLAIN, PLAIN],
  plain_cross: [PLAIN, PLAIN_CROSS],
};

/** Asked for from every kind of origin; the rest from the first and `cross`. */
const EVERYWHERE: readonly string[] = [
  ...['none', 'xrw', 'json', 'post_empty', 'head', 'many', 'if_none_match', 'range'],
  ...['spelled', 'spelled_known', 'json_charset', 'blank', 'no_cache'],
];

const CASES: Record<string, Case> = {};
for (const [where, [page, target]] of Object.entries(ORIGINS)) {
  for (const [name, step] of Object.entries(SETS)) {
    if (!['own', 'cross'].includes(where) && !EVERYWHERE.includes(name)) {
      continue;
    }
    for (const api of ['fetch', 'xhr'] as const) {
      CASES[`${where}__${name}__${api}`] = { page, target, steps: [{ ...step, api }] };
    }
  }
}

for (const [where, [page, target]] of Object.entries(ORIGINS)) {
  for (const method of Object.keys(OTHER_METHODS)) {
    for (const name of CHANGING) {
      if (
        (method === 'post' && name === 'get_type') ||
        (!['own', 'cross'].includes(where) && !EVERYWHERE.includes(name))
      ) {
        continue;
      }
      for (const api of ['fetch', 'xhr'] as const) {
        CASES[`${where}__${method}_${name}__${api}`] = {
          page,
          target,
          steps: [{ ...by(method, name), api }],
        };
      }
    }
  }
}

const asks = (steps: readonly Step[], more: Partial<Case> = {}): Case => ({
  page: PAGE,
  target: CROSS,
  steps: steps.map((step) => ({ headers: [XRW], ...step })),
  ...more,
});
const age = (value: string) => ({ preflight: { headers: { 'access-control-max-age': value } } });

// When a preflight is spared.
Object.assign(CASES, {
  age__absent: asks([{}, {}, { wait: 6_500 }]),
  age__600: asks(
    [
      {},
      {},
      { headers: [AUTH, XRW] },
      { headers: [AUTH] },
      { method: 'POST', body: 'a', headers: [XRW, ['Content-Type', 'text/plain']] },
      { headers: [XRW, JSON_TYPE], method: 'POST', body: JSON_BODY },
      { headers: [JSON_TYPE], method: 'POST', body: JSON_BODY },
      { api: 'xhr' },
      { headers: [['x-requested-with', 'another']] },
      { headers: [] },
      { method: 'HEAD' },
      { at: '/below' },
      { at: '?q=1' },
      { at: '?q=1' },
      { at: '?q=2' },
      { wait: 6_500 },
    ],
    age('600'),
  ),
  age__0: asks([{}, {}], age('0')),
  age__negative: asks([{}, {}], age('-1')),
  age__words: asks([{}, {}, { wait: 6_500 }], age('ten')),
  age__fraction: asks([{}, {}], age('600.5')),
  age__spaced: asks([{}, {}, { wait: 6_500 }], age(' 600 ')),
  age__list: asks([{}, {}], age('600, 600')),
  age__empty: asks([{}, {}, { wait: 6_500 }], age(' ')),
  age__huge: asks([{}, {}, { wait: 6_500 }], age('99999999999')),
  age__2: asks([{}, { wait: 1_000 }, { wait: 2_500 }], age('2')),
  age__8: asks([{}, { wait: 6_500 }, { wait: 3_000 }], age('8')),
  age__two_kinds: asks([{}, { headers: [AUTH] }, {}, { headers: [AUTH] }], age('600')),
  age__star: asks([{}, { headers: [['X-Other', '1']] }], {
    preflight: {
      headers: { 'access-control-max-age': '600', 'access-control-allow-headers': '*' },
    },
  }),
  age__more_allowed: asks([{}, { headers: [['X-Other', '1']] }], {
    preflight: {
      headers: {
        'access-control-max-age': '600',
        'access-control-allow-headers': 'x-requested-with, x-other',
      },
    },
  }),
  age__answer_refused: asks([{}, {}], {
    ...age('600'),
    answer: { headers: { 'access-control-allow-origin': '' } },
  }),
  age__answer_500: asks([{}, {}], { ...age('600'), answer: { status: 500 } }),
} satisfies Record<string, Case>);

// What refuses a preflight. Each is asked twice.
const allow = (headers: Answer, status?: number) =>
  asks([{}, {}], { preflight: { headers, ...(status === undefined ? {} : { status }) } });
Object.assign(CASES, {
  answer__200: allow({}, 200),
  answer__299: allow({}, 299),
  answer__304: allow({}, 304),
  answer__403: allow({}, 403),
  answer__404: allow({}, 404),
  answer__500: allow({}, 500),
  answer__302: allow({ location: '/landing' }, 302),
  answer__307: allow({ location: '/landing' }, 307),
  answer__no_origin: allow({ 'access-control-allow-origin': '' }),
  answer__other_origin: allow({ 'access-control-allow-origin': 'https://elsewhere.test' }),
  answer__star_origin: allow({ 'access-control-allow-origin': '*' }),
  answer__null_origin: allow({ 'access-control-allow-origin': 'null' }),
  answer__upper_origin: allow({ 'access-control-allow-origin': 'HTTPS://WWW.KAGE.TEST' }),
  answer__slash_origin: allow({ 'access-control-allow-origin': `${PAGE}/` }),
  answer__spaced_origin: allow({ 'access-control-allow-origin': `  ${PAGE}  ` }),
  answer__two_origins: allow({ 'access-control-allow-origin': [PAGE, PAGE] }),
  answer__no_headers: allow({ 'access-control-allow-headers': '' }),
  answer__star_headers: allow({ 'access-control-allow-headers': '*' }),
  answer__upper_headers: allow({ 'access-control-allow-headers': 'X-REQUESTED-WITH' }),
  answer__more_headers: allow({ 'access-control-allow-headers': 'x-a ,, X-Requested-With,x-b' }),
  answer__two_header_lines: allow({ 'access-control-allow-headers': ['x-a', 'x-requested-with'] }),
  answer__bad_headers: allow({ 'access-control-allow-headers': 'x-requested-with, not a name' }),
  answer__no_methods: allow({ 'access-control-allow-methods': '' }),
  answer__other_methods: allow({ 'access-control-allow-methods': 'PUT' }),
  answer__bad_methods: allow({ 'access-control-allow-methods': 'GET, not a method' }),
  answer__star_auth: asks([{ headers: [AUTH] }, { headers: [AUTH] }], {
    preflight: { headers: { 'access-control-allow-headers': '*' } },
  }),
  answer__other_methods_head: asks([{ method: 'HEAD' }, { method: 'HEAD' }], {
    preflight: { headers: { 'access-control-allow-methods': 'PUT' } },
  }),
  answer__lower_method_head: asks([{ method: 'HEAD' }, { method: 'HEAD' }], {
    preflight: { headers: { 'access-control-allow-methods': 'head' } },
  }),
  answer__star_and_auth: asks([{ headers: [AUTH] }], {
    preflight: { headers: { 'access-control-allow-headers': '*, authorization' } },
  }),
  answer__with_cookie: allow({ 'set-cookie': 'preflight=1; Secure; SameSite=None' }),
  answer__cached: allow({ 'cache-control': 'max-age=600' }),
  answer__other_methods_post: asks([{ headers: [JSON_TYPE], method: 'POST', body: JSON_BODY }], {
    preflight: { headers: { 'access-control-allow-methods': 'PUT' } },
  }),
} satisfies Record<string, Case>);

// Where the request itself is sent on. `$landing` is a path of the case.
const moved = (from: string, to: string, status: number, steps?: readonly Step[]) =>
  asks(steps ?? [{ headers: [XRW, AUTH] }], {
    target: from,
    answer: { status, headers: { location: `${to}/$landing` } },
  });
const post: readonly Step[] = [{ headers: [XRW, JSON_TYPE], method: 'POST', body: JSON_BODY }];
Object.assign(CASES, {
  moved__on_the_api: moved(CROSS, CROSS, 302),
  moved__to_a_third: moved(CROSS, THIRD, 302),
  moved__home: moved(CROSS, PAGE, 302),
  moved__away: moved(PAGE, CROSS, 302),
  moved__away_307_post: moved(PAGE, CROSS, 307, post),
  moved__away_302_post: moved(PAGE, CROSS, 302, post),
  moved__api_307_post: moved(CROSS, CROSS, 307, post),
  moved__api_302_post: moved(CROSS, CROSS, 302, post),
  moved__api_303_post: moved(CROSS, CROSS, 303, post),
  moved__within: moved(PAGE, PAGE, 302),
  moved__within_307_post: moved(PAGE, PAGE, 307, post),
  moved__api_307_empty: moved(CROSS, CROSS, 307, [{ headers: [XRW], method: 'POST' }]),
  moved__within_307_empty: moved(PAGE, PAGE, 307, [{ headers: [XRW], method: 'POST' }]),
  moved__api_accept: moved(CROSS, CROSS, 302, [{ headers: [['Accept', 'text/x-a'], XRW] }]),
  moved__api_if_none_match: moved(CROSS, CROSS, 302, [{ headers: [['If-None-Match', '"x"']] }]),
  moved__api_language_post: moved(CROSS, CROSS, 302, [
    {
      ...post[0],
      headers: [
        XRW,
        JSON_TYPE,
        ['Content-Language', 'de'],
        ['Content-Location', '/a'],
        ['Content-Encoding', 'identity'],
      ],
    },
  ]),
  moved__api_307_many: moved(CROSS, CROSS, 307, [
    { ...post[0], headers: [['X-Zeta', 'z'], JSON_TYPE, ['Content-Language', 'de'], XRW] },
  ]),
  moved__within_307_many: moved(PAGE, PAGE, 307, [
    { ...post[0], headers: [['X-Zeta', 'z'], JSON_TYPE, ['Content-Language', 'de'], XRW] },
  ]),
  moved__api_type_get: moved(CROSS, CROSS, 302, [{ headers: [JSON_TYPE, XRW] }]),
  moved__within_type_get: moved(PAGE, PAGE, 302, [{ headers: [JSON_TYPE, XRW] }]),
  moved__api_range: moved(CROSS, CROSS, 302, [{ headers: [['Range', 'bytes=0-1'], XRW] }]),
  moved__within_range: moved(PAGE, PAGE, 302, [{ headers: [['Range', 'bytes=0-1'], XRW] }]),
  moved__api_no_cache: moved(CROSS, CROSS, 302, [
    { headers: [['Cache-Control', 'no-cache'], ['Pragma', 'no-cache'], XRW] },
  ]),
  moved__within_if_none_match: moved(PAGE, PAGE, 302, [{ headers: [['If-None-Match', '"x"']] }]),
  moved__api_307_blank: moved(CROSS, CROSS, 307, [
    { headers: [JSON_TYPE], method: 'POST', body: '' },
  ]),
  moved__api_head: moved(CROSS, CROSS, 303, [{ headers: [XRW], method: 'HEAD' }]),
  moved__api_307_spelled: moved(CROSS, CROSS, 307, [
    {
      ...post[0],
      headers: [
        ['accept', 'text/x-a'],
        ['content-type', 'application/json'],
        ['x-lower', '1'],
      ],
    },
  ]),
  moved__api_twice: { ...moved(CROSS, CROSS, 302), onward: CROSS },
  moved__api_twice_post: { ...moved(CROSS, CROSS, 307, post), onward: CROSS },
  moved__third_and_back: { ...moved(CROSS, THIRD, 302), onward: CROSS },
  moved__within_then_away: { ...moved(PAGE, PAGE, 302), onward: CROSS },
  moved__home_then_within: { ...moved(CROSS, PAGE, 302), onward: PAGE },
  moved__away_and_home: { ...moved(PAGE, CROSS, 302), onward: PAGE },
  moved__simple_unpermitted: {
    ...moved(CROSS, THIRD, 302, [{ headers: [] }]),
    answer: {
      status: 302,
      headers: { location: `${THIRD}/$landing`, 'access-control-allow-origin': '' },
    },
  },
  moved__unpermitted: {
    ...moved(CROSS, CROSS, 302),
    answer: {
      status: 302,
      headers: { location: `${CROSS}/$landing`, 'access-control-allow-origin': '' },
    },
  },
  moved__simple_to_a_third: moved(CROSS, THIRD, 302, [{ headers: [] }]),
  moved__simple_away: moved(PAGE, CROSS, 302, [{ headers: [] }]),
} satisfies Record<string, Case>);
// What a page on https gets of plain http: asked for at once, with and
// without a preflight, and where a redirect leads there. The same hosts also
// answer over https, so that an upgrade would be seen.
for (const [where, target] of Object.entries({ cross: PLAIN_CROSS, self: PLAIN_SELF })) {
  for (const api of ['fetch', 'xhr'] as const) {
    for (const [how, step] of Object.entries<Step>({
      simple: { headers: [] },
      head: { headers: [], method: 'HEAD' },
      post: { headers: [['Content-Type', 'text/plain']], method: 'POST', body: 'a' },
      xrw: {},
    })) {
      CASES[`mixed_${where}__${how}__${api}`] = asks([{ ...step, api }], { target });
    }
    for (const [how, step, status] of [
      ['302', { headers: [] }, 302],
      ['302_xrw', {}, 302],
      ['307_post', { headers: [['Content-Type', 'text/plain']], method: 'POST', body: 'a' }, 307],
    ] as const) {
      CASES[`mixed_${where}__home_${how}__${api}`] = moved(PAGE, target, status, [
        { ...step, api },
      ]);
      CASES[`mixed_${where}__away_${how}__${api}`] = moved(CROSS, target, status, [
        { ...step, api },
      ]);
    }
  }
}
for (const [where, to] of [
  ['api', CROSS],
  ['within', PAGE],
] as const) {
  for (const status of [301, 302, 303, 307, 308]) {
    const names = [302, 303, 307].includes(status)
      ? CHANGING
      : ['if_none_match', 'range', 'no_cache'];
    for (const method of Object.keys(METHODS)) {
      for (const name of ['xrw', ...names]) {
        if (method === 'post' && name === 'get_type') {
          continue;
        }
        CASES[`moved__${where}_${String(status)}_${method}_${name}`] = moved(to, to, status, [
          by(method, name),
        ]);
      }
    }
  }
}
// To another origin only what Kage takes there (D50): it leaves an
// `If-None-Match` behind.
for (const [where, from, to] of [
  ['away', PAGE, CROSS],
  ['home', CROSS, PAGE],
  ['third', CROSS, THIRD],
] as const) {
  for (const status of [301, 302, 303, 307, 308]) {
    for (const method of Object.keys(METHODS)) {
      for (const name of ['xrw', 'range', 'no_cache', 'language', 'accept']) {
        CASES[`moved__${where}_${String(status)}_${method}_${name}`] = moved(from, to, status, [
          by(method, name),
        ]);
      }
    }
  }
}
// The same over HTTP/1.1, from a plain page, and by an `XMLHttpRequest`.
for (const [name, { page, target, steps, answer: sent }] of Object.entries(CASES)) {
  const [group, how = ''] = name.split('__');
  if (
    group !== 'moved' ||
    !/^(on_the_api|away|home|within|api_twice|(api|away|within)_30[27]_(post|empty|many|blank|spelled|(head|post|post_empty)_(if_none_match|range|no_cache))|(api|away|home|within)_30[18]_(get|post)_xrw|(api|within)_(if_none_match|type_get|range)|api_no_cache)$/.test(
      how,
    )
  ) {
    continue;
  }
  const xhr = steps.map((step) => ({ ...step, api: 'xhr' as const }));
  const there = (origin: string, to: Readonly<Record<string, string>>) => to[origin] ?? origin;
  const kinds: readonly [string, Readonly<Record<string, string>>][] = [
    ['h2', {}],
    ['h1', { [CROSS]: CROSS_H1 }],
    ['plain', { [PAGE]: PLAIN, [CROSS]: PLAIN_CROSS }],
  ];
  for (const [kind, to] of kinds) {
    const [, back = ''] = /^(.*)\/\$landing$/.exec(String(sent?.headers?.['location'])) ?? [];
    const again: Case = {
      page: there(page, to),
      target: there(target, to),
      steps,
      answer: { ...sent, headers: { location: `${there(back, to)}/$landing` } },
    };
    if (kind !== 'h2') {
      CASES[`moved_${kind}__${how}__fetch`] = again;
    }
    CASES[`moved_${kind}__${how}__xhr`] = { ...again, steps: xhr };
  }
}

/** How many addresses a browser remembers the preflight of. */
const REMEMBERED = 100;
const nth = (n: number): Step => ({ at: `?n=${String(n)}` });
// As many as it remembers and the first again, which is then the latest
// used; one more; and who had to go for it: the first, or the second?
CASES['limit__addresses'] = asks(
  [...Array.from({ length: REMEMBERED }, (_, n) => nth(n)), ...[0, REMEMBERED, 0, 1, 3].map(nth)],
  age('600'),
);

// Asked for again by a page of another origin, and by the first page loaded
// once more: what its preflight was good for.
const AGAIN = 'age__600';

/** The part of the page's `XMLHttpRequest` its script uses. */
interface PageRequest {
  readonly status: number;
  onload: () => void;
  onerror: () => void;
  open(method: string, url: string): void;
  setRequestHeader(name: string, value: string): void;
  send(body: string | null): void;
}
declare const XMLHttpRequest: new () => PageRequest;

interface Exchange {
  readonly case: string;
  /** 1 the plain page, 2 the first one, 3 the neighbour, 4 the first again. */
  readonly visit: number;
  readonly host: string;
  /** The connection, by the order it was opened in. */
  readonly connection: number;
  readonly http: string;
  readonly method: string;
  readonly path: string;
  readonly headers: readonly Line[];
}

const outFile = process.argv[process.argv.indexOf('--out') + 1];
if (!process.argv.includes('--out') || outFile === undefined) {
  throw new Error('missing --out');
}

const exchanges: Exchange[] = [];
const outcomes = new Map<string, unknown[]>();
const connections = new Map<unknown, number>();
let visit = 0;
let finished: (() => void) | undefined;

/** What runs in the page: the cases of its origin, and a report of each. */
async function script(cases: Readonly<Record<string, Case>>): Promise<void> {
  const call = async (name: string, target: string, step: Step): Promise<unknown> => {
    if (step.wait !== undefined) {
      await new Promise((resolve) => setTimeout(resolve, step.wait));
    }
    const at = `${target}/${name}${step.at ?? ''}`;
    if (step.api === 'xhr') {
      return new Promise((resolve) => {
        const request = new XMLHttpRequest();
        request.open(step.method ?? 'GET', at);
        for (const [header, value] of step.headers ?? []) {
          request.setRequestHeader(header, value);
        }
        request.onload = () => {
          resolve(request.status);
        };
        request.onerror = () => {
          resolve('error');
        };
        request.send(step.body ?? null);
      });
    }
    try {
      const response = await fetch(at, {
        method: step.method ?? 'GET',
        headers: (step.headers ?? []).map(([header, value]) => [header, value]),
        ...(step.body === undefined ? {} : { body: step.body }),
      });
      await response.text();
      return response.status;
    } catch (error) {
      return (error as Error).name;
    }
  };
  const all = async (name: string, { target, steps }: Case) => {
    const seen: unknown[] = [];
    for (const step of steps) {
      seen.push(await call(name, target, step));
    }
    return [name, seen];
  };
  const entries = Object.entries(cases);
  const report: unknown[] = [];
  // Those that wait run beside each other, after the rest.
  for (const [name, entry] of entries) {
    if (entry.steps.every((step) => step.wait === undefined)) {
      report.push(await all(name, entry));
    }
  }
  const waiting = entries.filter(([, entry]) => entry.steps.some((step) => step.wait));
  report.push(...(await Promise.all(waiting.map(([name, entry]) => all(name, entry)))));
  await fetch('/done', { method: 'POST', body: JSON.stringify(report) });
}

const markup = (origin: string): string => {
  const own = Object.fromEntries(
    Object.entries(CASES).filter(([name, { page }]) =>
      visit <= 2 ? page === origin : name === AGAIN,
    ),
  );
  return `<!doctype html><html><head><title>script</title></head><body><script>
(${script.toString()})(${JSON.stringify(own)});
</script></body></html>`;
};

/** The headers a preflight's or a request's answer has unless told otherwise. */
function permission(headers: http.IncomingHttpHeaders, isPreflight: boolean): Answer {
  const { origin } = headers;
  if (origin === undefined) {
    return {};
  }
  const asked = headers['access-control-request-headers'];
  const method = headers['access-control-request-method'];
  return {
    'access-control-allow-origin': origin,
    ...(isPreflight && method !== undefined ? { 'access-control-allow-methods': method } : {}),
    ...(isPreflight && asked !== undefined ? { 'access-control-allow-headers': asked } : {}),
  };
}

const answered = (standard: Answer, own: Answer | undefined, name: string) =>
  Object.fromEntries(
    Object.entries({ ...standard, ...own })
      .filter(([, value]) => value !== '')
      .map(([header, value]) => [
        header,
        typeof value === 'string' ? value.replace('$landing', `landing/${name}`) : [...value],
      ]),
  );

function answer(
  request: IncomingMessage | Http2ServerRequest,
  response: ServerResponse | Http2ServerResponse,
): void {
  const session = 'stream' in request ? request.stream.session : request.socket;
  const connection = connections.get(session) ?? connections.size + 1;
  connections.set(session, connection);
  const authority = request.headers[':authority'] ?? request.headers.host;
  const host = String(authority).split(':')[0] ?? '';
  const url = request.url ?? '/';
  const chunks: Buffer[] = [];
  request.on('data', (chunk: Buffer) => chunks.push(chunk));
  request.on('end', () => {
    const body = Buffer.concat(chunks).toString('utf8');
    const reply = (status: number, headers: Answer, text = '') => {
      const lines = headers as Record<string, string | string[]>;
      (response as ServerResponse).writeHead(status, lines);
      (response as ServerResponse).end(text);
    };
    if (url === '/done') {
      for (const [name, seen] of JSON.parse(body) as [string, unknown[]][]) {
        outcomes.set(name, [...(outcomes.get(name) ?? []), seen]);
      }
      reply(204, {});
      finished?.();
      return;
    }
    const [, first = '', second = '', third = ''] = url.split(/[/?]/);
    const landed = first === 'landing';
    const name = landed ? second : first;
    const entry = CASES[name];
    if (entry === undefined) {
      const secure = 'encrypted' in request.socket || request.httpVersion === '2.0';
      if (url !== '/page') {
        reply(404, {});
        return;
      }
      reply(
        200,
        {
          'content-type': 'text/html',
          'cache-control': 'no-store',
          'set-cookie': `visitor=7; Max-Age=86400; Domain=${host.split('.').slice(-2).join('.')}`,
        },
        markup(`${secure ? 'https' : 'http'}://${host}`),
      );
      return;
    }
    const lines: Line[] = [];
    for (let at = 0; at < request.rawHeaders.length; at += 2) {
      lines.push([request.rawHeaders[at] ?? '', request.rawHeaders[at + 1] ?? '']);
    }
    exchanges.push({
      case: name,
      visit,
      host,
      connection,
      http: request.httpVersion,
      method: request.method ?? '',
      path: url,
      headers: lines,
    });
    const isPreflight =
      request.method === 'OPTIONS' &&
      request.headers['access-control-request-method'] !== undefined;
    const standard = permission(request.headers, isPreflight);
    if (isPreflight) {
      const own = landed ? undefined : entry.preflight;
      reply(own?.status ?? 204, answered(standard, own?.headers, name));
      return;
    }
    const onward =
      entry.onward !== undefined && third === ''
        ? { status: entry.answer?.status ?? 302, headers: { location: `${entry.onward}${url}/on` } }
        : undefined;
    const own = landed ? onward : entry.answer;
    reply(
      own?.status ?? 200,
      answered(
        { ...standard, 'content-type': 'text/plain', 'cache-control': 'no-store' },
        own?.headers,
        name,
      ),
      request.method === 'HEAD' ? '' : 'ok',
    );
  });
}

const hostOf = (origin: string): string => new URL(origin).hostname;
const root = mkdtempSync(path.join(tmpdir(), 'kage-capture-preflight-'));
const secure = [PAGE, SITE, CROSS, CROSS_H1, THIRD, NEIGHBOUR].map(hostOf);
const tls = await certificate(root, secure);
const servers = {
  h2: http2.createSecureServer({ key: tls.key, cert: tls.cert }, answer),
  h1: https.createServer({ key: tls.key, cert: tls.cert, ALPNProtocols: ['http/1.1'] }, answer),
  plain: http.createServer(answer),
};
// Node closes a connection nobody used for 5 s. A browser then opens another
// in the middle of a case, at a moment no two captures agree on.
servers.h1.keepAliveTimeout = 0;
servers.plain.keepAliveTimeout = 0;
const portOf = async (server: http2.Http2SecureServer | https.Server | http.Server) => {
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  return (server.address() as AddressInfo).port;
};
const ports = {
  h2: await portOf(servers.h2),
  h1: await portOf(servers.h1),
  plain: await portOf(servers.plain),
};
const proxy = await startTestProxy({
  httpPort: ports.plain,
  tunnels: Object.fromEntries(
    secure.map((host) => [`${host}:443`, host === hostOf(CROSS_H1) ? ports.h1 : ports.h2]),
  ),
});
const browser = await captureBrowser(root, tls.ca, proxy);
try {
  // The pages one after the other; the first once more, for what a new page
  // of the same browser still knows of a preflight. The plain page goes
  // before it: it asks for more addresses than a browser remembers.
  await browser.session(async (open) => {
    for (const origin of [PLAIN, PAGE, NEIGHBOUR, PAGE]) {
      visit += 1;
      const done = new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => {
          reject(new Error(`${origin} did not finish: ${JSON.stringify(exchanges.at(-1))}`));
        }, 60_000);
        finished = () => {
          clearTimeout(timer);
          resolve();
        };
      });
      await Promise.all([open(`${origin}/page`), done]);
    }
  });
} finally {
  await browser.close();
  await proxy.stop();
  for (const server of Object.values(servers)) {
    server.close();
  }
  rmSync(root, { recursive: true, force: true });
}

/**
 * The lines every request has with the same value, written once: in a
 * request such a line is its name alone.
 */
const USUAL = [
  ...['user-agent', 'accept-language', 'accept-encoding'],
  ...['sec-fetch-dest', 'sec-fetch-mode', 'te'],
] as const;
const first = exchanges.find(({ http: version }) => version === '2.0');
const usual = Object.fromEntries(
  USUAL.map((name) => [
    name,
    first?.headers.find(([header]) => header.toLowerCase() === name)?.[1] ?? '',
  ]),
);
const written = ([name, value]: Line): string =>
  usual[name.toLowerCase()] === value ? name : `${name}: ${value}`;

/** One line per request, so that a diff shows which one changed. */
const cases = Object.entries(CASES).map(([name, about]) => {
  const { steps, ...rest } = about;
  const seen = exchanges.filter((entry) => entry.case === name);
  const kept = { ...rest, steps, outcomes: outcomes.get(name) ?? [] };
  const lines = name.startsWith('limit')
    ? seen.map((entry) => ({ method: entry.method, path: entry.path }))
    : seen.map(({ visit, host, connection, http, method, path, headers }) => ({
        ...{ visit, host, connection, http, method, path },
        headers: headers.filter(([header]) => !header.startsWith(':')).map(written),
      }));
  return `  ${JSON.stringify(name)}: {
    "case": ${JSON.stringify(kept)},
    "requests": [
${lines.map((line) => `      ${JSON.stringify(line)}`).join(',\n')}
    ]
  }`;
});
const head = JSON.stringify({
  engine: 'firefox',
  browser_version: browser.version(),
  recorded: new Date().toISOString().slice(0, 10),
  usual,
}).slice(1, -1);
writeFileSync(outFile, `{${head}, "cases": {\n${cases.join(',\n')}\n}}\n`);
process.stdout.write(`${String(exchanges.length)} requests of ${String(cases.length)} cases\n`);
process.exit(0);
