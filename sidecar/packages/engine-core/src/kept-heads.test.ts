import { describe, expect, it } from 'vitest';

import { KEPT_HEAD_SIZE, KEPT_HEADS_AGE_MS, KeptHeads } from './kept-heads.js';

const page = 'https://www.example.org/page';
const DAY = 24 * 60 * 60 * 1000;
const full = [
  { name: 'Content-Type', value: 'text/html; charset=utf-8' },
  { name: 'ETag', value: '"v1"' },
  { name: 'Cache-Control', value: 'no-cache' },
  { name: 'Set-Cookie', value: 'visit=1' },
  { name: 'Connection', value: 'keep-alive' },
  { name: 'Content-Length', value: '120' },
  { name: 'Date', value: 'Tue, 03 Nov 2026 20:00:00 GMT' },
];
const notModified = [
  { name: 'ETag', value: '"v1"' },
  { name: 'Cache-Control', value: 'no-cache, private' },
  { name: 'Date', value: 'Wed, 04 Nov 2026 09:00:00 GMT' },
  { name: 'Connection', value: 'close' },
  { name: 'Content-Length', value: '0' },
  { name: 'X-New', value: 'yes' },
];

describe('the heads of the pages a persona’s browser keeps (F178)', () => {
  it('shows a 304 as the kept page, its head brought up to date by the 304’s fields', () => {
    const heads = new KeptHeads();
    heads.note(`${page}#top`, 200, full, 0);
    expect(heads.shown(page, notModified, DAY)).toEqual({
      status: 200,
      headers: [
        { name: 'Content-Type', value: 'text/html; charset=utf-8' },
        { name: 'ETag', value: '"v1"' },
        { name: 'Cache-Control', value: 'no-cache, private' },
        // Kept as it was: the 304 does not update the length of the body.
        { name: 'Content-Length', value: '120' },
        { name: 'Date', value: 'Wed, 04 Nov 2026 09:00:00 GMT' },
        { name: 'X-New', value: 'yes' },
      ],
    });
    // A 304 brings the kept head up to date for the next time too.
    heads.note(page, 304, notModified, DAY);
    expect(heads.shown(page, [], 2 * DAY)?.headers).toContainEqual({
      name: 'X-New',
      value: 'yes',
    });
  });

  it('puts the lines of a 304 where the kept ones of their name began, and new names at the end', () => {
    const heads = new KeptHeads();
    const line = (name: string, value: string) => ({ name, value });
    heads.note(
      page,
      200,
      [line('ETag', '"v1"'), line('Vary', 'a'), line('X-One', '1'), line('vary', 'b')],
      0,
    );
    const fresh = [
      line('X-New', '1'),
      line('VARY', 'c'),
      line('X-Other', ''),
      line('Vary', 'd'),
      line('x-new', '2'),
      line('Vary', 'c'),
    ];
    expect(heads.shown(page, fresh, 1)?.headers).toEqual([
      line('ETag', '"v1"'),
      line('VARY', 'c'),
      line('Vary', 'd'),
      line('Vary', 'c'),
      line('X-One', '1'),
      line('X-New', '1'),
      line('X-Other', ''),
      line('x-new', '2'),
    ]);
  });

  it('reads each line of a 304 as often, however many names it has', () => {
    const readsOfEach = (count: number) => {
      let reads = 0;
      const names = Array.from({ length: count }, (_, index) => `X-${String(index)}`);
      const heads = new KeptHeads();
      heads.note(page, 200, [...full, ...names.map((name) => ({ name, value: 'a' }))], 0);
      const fresh = names.map((name) => ({
        get name() {
          reads += 1;
          return name;
        },
        value: 'b',
      }));
      expect(heads.shown(page, fresh, 1)?.headers.at(-1)?.value).toBe('b');
      return reads / count;
    };
    expect(readsOfEach(40)).toBe(readsOfEach(10));
  });

  it('keeps no head larger than its bound, and lets go of the one it had', () => {
    const large = [
      { name: 'ETag', value: '"v1"' },
      { name: 'X-Large', value: 'x'.repeat(KEPT_HEAD_SIZE - 'ETag"v1"X-Large'.length) },
    ];
    const heads = new KeptHeads();
    heads.note(page, 200, large, 0);
    expect(heads.shown(page, [], 0)?.headers).toEqual(large);
    // A 304 may make it larger than that, and a page may come with a larger one.
    const more = [{ name: 'X', value: '' }];
    expect(heads.shown(page, more, 0)).toBeNull();
    expect(heads.size).toBe(0);
    for (const [status, headers] of [
      [304, more],
      [200, [...large, ...more]],
    ] as const) {
      heads.note(page, 200, large, 0);
      expect(heads.size).toBe(1);
      heads.note(page, status, headers, 1);
      expect(heads.size).toBe(0);
    }
    // Nor is one read from a file.
    const file = (headers: readonly object[]) =>
      JSON.stringify({ version: 1, heads: [{ url: page, status: 200, at: 0, headers }] });
    expect(KeptHeads.parse(file(large)).size).toBe(1);
    expect(KeptHeads.parse(file([...large, ...more])).size).toBe(0);
  });

  it('keeps the kept page’s type and validator where a 304 names others (browser-03)', () => {
    const heads = new KeptHeads();
    heads.note(page, 200, full, 0);
    const odd = [
      { name: 'Content-Type', value: 'text/plain' },
      { name: 'ETag', value: '"v2"' },
      { name: 'Content-Encoding', value: 'gzip' },
      { name: 'Content-Location', value: '/elsewhere' },
      { name: 'Content-Range', value: 'bytes 0-0/1' },
      { name: 'Content-MD5', value: 'x' },
      { name: 'Trailer', value: 'Expires' },
      { name: 'Proxy-Authenticate', value: 'Basic' },
      { name: 'Cache-Control', value: 'max-age=60' },
    ];
    const shown = heads.shown(page, odd, 1);
    expect(shown?.headers).toEqual([
      { name: 'Content-Type', value: 'text/html; charset=utf-8' },
      { name: 'ETag', value: '"v1"' },
      { name: 'Cache-Control', value: 'max-age=60' },
      { name: 'Content-Length', value: '120' },
      { name: 'Date', value: 'Tue, 03 Nov 2026 20:00:00 GMT' },
    ]);
    // And the next time: the kept head brought up to date keeps them too.
    heads.note(page, 304, odd, 1);
    expect(
      heads.shown(page, [], 2)?.headers.find((line) => line.name === 'Content-Type')?.value,
    ).toBe('text/html; charset=utf-8');
  });

  it('reads a value a file of an older sidecar joined with a line feed as its lines (browser-01)', () => {
    const heads = KeptHeads.parse(
      JSON.stringify({
        version: 1,
        heads: [
          {
            url: page,
            status: 401,
            at: 0,
            headers: [
              { name: 'ETag', value: '"a"' },
              { name: 'WWW-Authenticate', value: 'Negotiate\nNTLM' },
            ],
          },
        ],
      }),
    );
    expect(heads.shown(page, [], 0)?.headers).toEqual([
      { name: 'ETag', value: '"a"' },
      { name: 'WWW-Authenticate', value: 'Negotiate' },
      { name: 'WWW-Authenticate', value: 'NTLM' },
    ]);
  });

  it('does not trust the type in a file of before version 2, which may be a 304’s (F231)', () => {
    const heads = new KeptHeads();
    heads.note(page, 200, full, 0);
    const written = heads.serialize(0);
    const types = (text: string) =>
      KeptHeads.parse(text)
        .shown(page, [], 0)
        ?.headers.filter((line) => line.name.toLowerCase() === 'content-type');
    expect(types(written)).toEqual([full[0]]);
    const file = JSON.parse(written) as Record<string, unknown>;
    for (const version of [1, undefined]) {
      const old = JSON.stringify({ ...file, version });
      expect(types(old)).toEqual([]);
      // The rest of the head is the page's.
      expect(KeptHeads.parse(old).shown(page, [], 0)).toMatchObject({
        status: 200,
        headers: [
          { name: 'ETag', value: '"v1"' },
          { name: 'Cache-Control', value: 'no-cache' },
          {},
          {},
        ],
      });
      // Answered whole again, its type is known again, in the file too.
      const again = KeptHeads.parse(old);
      again.note(page, 200, full, 1);
      expect(types(again.serialize(1))).toEqual([full[0]]);
    }
  });

  it('keeps no state the page set and nothing of one connection', () => {
    const heads = new KeptHeads();
    heads.note(page, 200, full, 0);
    const names = heads.shown(page, [], 0)?.headers.map((line) => line.name.toLowerCase());
    expect(names).not.toContain('set-cookie');
    expect(names).not.toContain('connection');
    expect(JSON.parse(heads.serialize(0))).toMatchObject({ version: 2 });
    expect(heads.serialize(0)).not.toContain('visit=1');
  });

  it('knows nothing of a page it never saw, a redirect, or a page without a validator', () => {
    const heads = new KeptHeads();
    expect(heads.shown(page, notModified, 0)).toBeNull();
    heads.note(page, 302, [...full, { name: 'Location', value: '/next' }], 0);
    expect(heads.shown(page, notModified, 0)).toBeNull();
    heads.note(page, 200, [{ name: 'Content-Type', value: 'text/html' }], 0);
    expect(heads.shown(page, notModified, 0)).toBeNull();
    // A 304 of a page whose head is not kept stays unknown.
    heads.note(page, 304, notModified, 0);
    expect(heads.size).toBe(0);
    // A proxy's 407 before the page's answer is no answer of the site.
    heads.note(page, 200, full, 0);
    heads.note(page, 407, [{ name: 'Proxy-Authenticate', value: 'Basic' }], 1);
    expect(heads.shown(page, notModified, 1)?.status).toBe(200);
    // A page that lost its validator is no longer kept.
    heads.note(page, 200, full, 0);
    heads.note(page, 200, [{ name: 'Content-Type', value: 'text/html' }], 1);
    expect(heads.shown(page, notModified, 1)).toBeNull();
    // Last-Modified is a validator too, and an error page can be kept.
    heads.note(page, 404, [{ name: 'Last-Modified', value: 'Tue, 03 Nov 2026 20:00:00 GMT' }], 0);
    expect(heads.shown(page, [], 0)?.status).toBe(404);
  });

  it('keeps the pages answered last, and none older than its bound', () => {
    const heads = new KeptHeads([], 3);
    for (const [index, name] of ['a', 'b', 'c', 'd'].entries()) {
      heads.note(`https://www.example.org/${name}`, 200, full, index);
    }
    expect(heads.size).toBe(3);
    expect(heads.shown('https://www.example.org/a', [], 4)).toBeNull();
    // Answered again, a page is the newest: the next one in pushes out the oldest.
    heads.note('https://www.example.org/b', 200, full, 5);
    heads.note('https://www.example.org/e', 200, full, 6);
    expect(heads.shown('https://www.example.org/b', [], 7)).not.toBeNull();
    expect(heads.shown('https://www.example.org/c', [], 7)).toBeNull();

    const aging = new KeptHeads();
    aging.note(page, 200, full, 0);
    expect(aging.shown(page, [], KEPT_HEADS_AGE_MS)).not.toBeNull();
    expect(aging.shown(page, [], KEPT_HEADS_AGE_MS + 1)).toBeNull();
  });

  it('reads back what it wrote, and nothing of a file it did not', () => {
    const heads = new KeptHeads();
    heads.note('https://www.example.org/a', 200, full, 10);
    heads.note('https://www.example.org/b', 200, full, 20);
    const again = KeptHeads.parse(heads.serialize(30));
    expect(again.size).toBe(2);
    expect(again.shown('https://www.example.org/a', [], 30)).toEqual(
      heads.shown('https://www.example.org/a', [], 30),
    );
    // What is too old is not written.
    expect(KeptHeads.parse(heads.serialize(KEPT_HEADS_AGE_MS + 15)).size).toBe(1);
    for (const text of [null, '', 'not json', '{}', '{"heads":3}', '{"heads":[{"url":1}]}']) {
      expect(KeptHeads.parse(text).size, String(text)).toBe(0);
    }
    expect(
      KeptHeads.parse(
        '{"heads":[{"url":"u","status":200,"at":1,"headers":[{"name":"ETag","value":"x"}]},{"url":"v","status":200,"at":1,"headers":[1]}]}',
      ).size,
    ).toBe(1);
  });
});
