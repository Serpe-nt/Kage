import { mkdir, mkdtemp, readFile, readdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { MAX_URL_LENGTH } from '@kage/contract';
import { describe, expect, it } from 'vitest';

import {
  ArtifactPathError,
  ArtifactWriter,
  EngineError,
  SeededRandom,
  XhrCollector,
  addressKey,
  artifactSegments,
  browserMajorOfUserAgent,
  captureBody,
  challengeSignals,
  checkBodies,
  createStubEngine,
  cutBodies,
  headerValue,
  hostOf,
  httpOrigin,
  isOverlong,
  letGoOfBody,
  majorOfVersion,
  matchesContentType,
  mediaType,
  moveToVersion,
  osOfHintPlatform,
  osOfPlatform,
  osOfUserAgent,
  parseFingerprint,
  signalAddress,
  silentLog,
  summarize,
  toHeaders,
  truncateText,
  withSeededMathRandom,
  type FingerprintDocument,
} from './index.js';

const SEED = '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac';
const OTHER_SEED = SEED.replace(/^5/, '6');

describe('createStubEngine', () => {
  it.each(['chromium', 'firefox'] as const)(
    'reports an idle %s engine without a browser',
    (name) => {
      const engine = createStubEngine(name);
      expect(engine.name).toBe(name);
      expect(engine.status()).toEqual({ browserVersion: null });
    },
  );

  it('answers not_implemented to everything that needs a browser', async () => {
    const engine = createStubEngine('firefox');
    for (const call of [
      () =>
        engine.generatePersona({
          seed: SEED,
          claimed_os: 'linux',
          languages: ['en'],
          generator: 'camoufox-js',
        }),
      () => engine.openContext({} as never),
      () => engine.upgradePersona({ fingerprint: {} }),
    ]) {
      const error: unknown = await call().catch((thrown: unknown) => thrown);
      expect(error).toBeInstanceOf(EngineError);
      expect((error as EngineError).code).toBe('not_implemented');
      expect((error as EngineError).message).toContain('firefox');
    }
  });

  it('closes more than once without error', async () => {
    const engine = createStubEngine('chromium');
    await expect(engine.close()).resolves.toBeUndefined();
    await expect(engine.close()).resolves.toBeUndefined();
  });

  it('has a log that drops everything', () => {
    expect(() => {
      silentLog.info({}, 'a');
      silentLog.warn({}, 'a');
      silentLog.error({}, 'a');
    }).not.toThrow();
  });
});

describe('SeededRandom', () => {
  it('gives the same stream for the same seed and label', () => {
    const [a, b] = [new SeededRandom(SEED, 'x'), new SeededRandom(SEED, 'x')];
    const draws = Array.from({ length: 50 }, () => a.next());
    expect(Array.from({ length: 50 }, () => b.next())).toEqual(draws);
    expect(new Set(draws).size).toBe(50);
    for (const draw of draws) {
      expect(draw).toBeGreaterThanOrEqual(0);
      expect(draw).toBeLessThan(1);
    }
  });

  it('gives unrelated streams for another seed or another label', () => {
    const first = (seed: string, label: string) => new SeededRandom(seed, label).nextUint64();
    expect(first(SEED, 'x')).not.toBe(first(OTHER_SEED, 'x'));
    expect(first(SEED, 'x')).not.toBe(first(SEED, 'y'));
  });

  it('pins the algorithm: a recorded seed replays the same numbers after any upgrade', () => {
    const random = new SeededRandom(SEED, 'pinned');
    expect([random.nextUint64(), random.nextUint64()].map(String)).toMatchInlineSnapshot(`
      [
        "3802886577532542181",
        "3452404577468067120",
      ]
    `);
  });

  it('draws integers inside a range, both ends included', () => {
    const random = new SeededRandom(SEED, 'range');
    const draws = Array.from({ length: 400 }, () => random.integer(2, 5));
    expect(new Set(draws)).toEqual(new Set([2, 3, 4, 5]));
    expect(random.integer(7, 7)).toBe(7);
    expect(() => random.integer(5, 2)).toThrow(RangeError);
    expect(() => random.integer(0.5, 2)).toThrow(RangeError);
  });

  it.each(['', 'abc', SEED.toUpperCase(), `${SEED}0`])('refuses the seed %j', (seed) => {
    expect(() => new SeededRandom(seed, 'x')).toThrow(/64 lower-case hexadecimal/);
  });
});

describe('withSeededMathRandom', () => {
  it('makes Math.random reproducible inside and restores it afterwards', () => {
    const original = Math.random;
    const draw = () => withSeededMathRandom(SEED, 'gen', () => [Math.random(), Math.random()]);
    expect(draw()).toEqual(draw());
    expect(withSeededMathRandom(OTHER_SEED, 'gen', () => Math.random())).not.toBe(draw()[0]);
    expect(Math.random).toBe(original);
  });

  it('restores Math.random when the function throws', () => {
    const original = Math.random;
    expect(() =>
      withSeededMathRandom(SEED, 'gen', () => {
        throw new Error('boom');
      }),
    ).toThrow('boom');
    expect(Math.random).toBe(original);
  });

  it('refuses to nest and refuses an asynchronous function', () => {
    const original = Math.random;
    expect(() =>
      withSeededMathRandom(SEED, 'a', () => withSeededMathRandom(SEED, 'b', () => 1)),
    ).toThrow(/must not nest/);
    expect(() => withSeededMathRandom(SEED, 'a', () => Promise.resolve(1))).toThrow(/synchronous/);
    expect(Math.random).toBe(original);
    expect(withSeededMathRandom(SEED, 'a', () => 1)).toBe(1);
  });
});

describe('content types', () => {
  it('reads the media type without parameters and case', () => {
    expect(mediaType('Application/JSON; charset=utf-8')).toBe('application/json');
    expect(mediaType('  ')).toBeNull();
    expect(mediaType(null)).toBeNull();
    expect(mediaType(undefined)).toBeNull();
  });

  it.each([
    ['application/json; charset=utf-8', ['application/json'], true],
    ['application/ld+json', ['+json'], true],
    ['application/json', ['+json'], false],
    ['text/html', ['text/*'], true],
    ['text/html', ['TEXT/*'], true],
    ['image/png', ['*/*'], true],
    ['image/png', ['text/*', 'application/json'], false],
    ['application/jsonp', ['application/json'], false],
    [null, ['*/*'], false],
    ['text/plain', [], false],
  ])('%j against %j is %j', (contentType, patterns, expected) => {
    expect(matchesContentType(contentType, patterns)).toBe(expected);
  });
});

describe('captureBody', () => {
  it('keeps a text body as text', () => {
    expect(captureBody(Buffer.from('{"a":"ä"}'), 100)).toEqual({
      bytes: 10,
      truncated: false,
      encoding: 'utf8',
      data: '{"a":"ä"}',
    });
    expect(captureBody(new Uint8Array(), 10)).toEqual({
      bytes: 0,
      truncated: false,
      encoding: 'utf8',
      data: '',
    });
  });

  it('cuts at the limit and never inside a character', () => {
    const body = Buffer.from('aä€😀z');
    // a=1 byte, ä=2, €=3, 😀=4: every cut inside a character steps back.
    expect(captureBody(body, 2)).toMatchObject({
      bytes: 11,
      truncated: true,
      encoding: 'utf8',
      data: 'a',
    });
    expect(captureBody(body, 5)).toMatchObject({ truncated: true, data: 'aä' });
    expect(captureBody(body, 9)).toMatchObject({ truncated: true, data: 'aä€' });
    expect(captureBody(body, 10)).toMatchObject({ truncated: true, data: 'aä€😀' });
    expect(captureBody(body, 11)).toMatchObject({ truncated: false, data: 'aä€😀z' });
  });

  it('loses nothing of a cut body that is not UTF-8 (F614)', () => {
    // windows-1252's `é` begins a character of UTF-8, a Shift_JIS one is none.
    for (const [sent, most] of [
      ['636166e920', 4],
      ['6162638ae020', 5],
    ] as const) {
      const body = Buffer.from(sent, 'hex');
      expect(captureBody(body, most), sent).toEqual({
        bytes: body.byteLength,
        truncated: true,
        encoding: 'base64',
        data: body.subarray(0, most).toString('base64'),
      });
    }
    // Only ASCII before it, and nothing after it: whose character it is nobody can say.
    const start = Buffer.from('aä€').subarray(0, 2);
    expect(captureBody(start, 2, 6)).toMatchObject({ encoding: 'base64', data: 'YcM=' });
    expect(captureBody(Buffer.from('abc'), 2)).toMatchObject({ encoding: 'utf8', data: 'ab' });
  });

  it('keeps the byte order mark a body begins with (F566)', () => {
    const marked = Buffer.from([0xef, 0xbb, 0xbf, 0xc3, 0xa4]);
    const kept = captureBody(marked, 100);
    expect(kept).toMatchObject({ bytes: 5, truncated: false, encoding: 'utf8' });
    expect(Buffer.from(kept.data)).toEqual(marked);
    expect(Buffer.from(captureBody(marked, 4).data)).toEqual(marked.subarray(0, 3));
  });

  it('writes a body that is not UTF-8 as base64', () => {
    const png = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0xff, 0xfe]);
    expect(captureBody(png, 100)).toEqual({
      bytes: 6,
      truncated: false,
      encoding: 'base64',
      data: Buffer.from(png).toString('base64'),
    });
    expect(captureBody(png, 4)).toEqual({
      bytes: 6,
      truncated: true,
      encoding: 'base64',
      data: Buffer.from(png.subarray(0, 4)).toString('base64'),
    });
  });
});

describe('text and header helpers', () => {
  it('cuts a text at a byte limit on a character boundary', () => {
    expect(truncateText('abc', 3)).toEqual({ text: 'abc', truncated: false });
    expect(truncateText('aä€', 2)).toEqual({ text: 'a', truncated: true });
    expect(truncateText('aä€', 3)).toEqual({ text: 'aä', truncated: true });
    expect(truncateText('€', 0)).toEqual({ text: '', truncated: true });
    // Half a pair is one character of three bytes, cut or not.
    expect(truncateText('a\ud83dz', 5)).toEqual({ text: 'a\ufffdz', truncated: false });
    expect(truncateText('a\ud83dz', 4)).toEqual({ text: 'a\ufffd', truncated: true });
  });

  it('cuts a document where Kage cuts one it judged whole', async () => {
    // Kage's own cut (`keep_only` of kage-scheduler) is held to the same table.
    const table = new URL('../../../../tests/fixtures/document-cuts.json', import.meta.url);
    const rows = JSON.parse(await readFile(table, 'utf8')) as {
      what: string;
      html: string;
      kept_bytes: number[];
    }[];
    expect(rows.length).toBeGreaterThan(5);
    for (const { what, html, kept_bytes } of rows) {
      const bytes = Buffer.from(html, 'utf8');
      for (const [most, kept] of kept_bytes.entries()) {
        expect(truncateText(html, most), `${what} at ${String(most)}`).toEqual({
          text: bytes.subarray(0, kept).toString('utf8'),
          truncated: kept < bytes.byteLength,
        });
      }
    }
  });

  it('lower-cases header names, keeps order and repeats, and finds a value', () => {
    const headers = toHeaders([
      { name: 'Content-Type', value: 'text/html' },
      { name: 'Set-Cookie', value: 'a=1' },
      { name: 'set-cookie', value: 'b=2' },
    ]);
    expect(headers.map((header) => header.name)).toEqual([
      'content-type',
      'set-cookie',
      'set-cookie',
    ]);
    expect(headerValue(headers, 'SET-COOKIE')).toBe('a=1');
    expect(headerValue(headers, 'location')).toBeNull();
  });

  it('reads hosts and origins and gives null for what has none', () => {
    expect(hostOf('https://CDN.Example.org:8443/a.js')).toBe('cdn.example.org');
    expect(hostOf('data:text/plain,x')).toBeNull();
    expect(hostOf('not a url')).toBeNull();
    expect(httpOrigin('https://example.org:8443/a?b#c')).toBe('https://example.org:8443');
    expect(httpOrigin('about:blank')).toBeNull();
    expect(httpOrigin('nope')).toBeNull();
  });
});

describe('XhrCollector', () => {
  const observed = (body: string | null, contentType = 'application/json; charset=utf-8') => ({
    url: 'https://example.org/api',
    method: 'GET',
    kind: 'fetch' as const,
    status: 200,
    contentType,
    body: body === null ? null : Buffer.from(body),
    size: Buffer.byteLength(body ?? ''),
  });

  it('keeps nothing without a filter', () => {
    const collector = new XhrCollector(null);
    expect(collector.wants('application/json')).toBe(false);
    collector.add(observed('{}'));
    expect(collector.responses()).toEqual([]);
    expect(collector.dropped).toBe(1);
  });

  it('keeps matching responses, cuts their bodies and reports a missing body as null', () => {
    const collector = new XhrCollector({ content_types: ['application/json'], max_bytes: 4 });
    expect(collector.wants('text/html')).toBe(false);
    expect(collector.wants('application/json')).toBe(true);
    collector.add(observed('{"a":1}'));
    collector.add(observed(null));
    expect(collector.responses()).toEqual([
      {
        url: 'https://example.org/api',
        method: 'GET',
        kind: 'fetch',
        status: 200,
        content_type: 'application/json',
        body: { bytes: 7, truncated: true, encoding: 'utf8', data: '{"a"' },
      },
      {
        url: 'https://example.org/api',
        method: 'GET',
        kind: 'fetch',
        status: 200,
        content_type: 'application/json',
        body: null,
      },
    ]);
    expect(collector.dropped).toBe(0);
  });

  it('gives text without the byte order mark in front of it, for whoever parses it', () => {
    const collector = new XhrCollector({ content_types: ['*/*'], max_bytes: 10 });
    collector.add(observed('\uFEFF{}'));
    expect(collector.responses()[0]?.body).toEqual({
      bytes: 5,
      truncated: false,
      encoding: 'utf8',
      data: '{}',
    });
  });

  it('stops at max_responses and counts what it dropped', () => {
    const collector = new XhrCollector({ content_types: ['*/*'], max_bytes: 10, max_responses: 2 });
    for (let index = 0; index < 5; index += 1) {
      if (collector.wants('text/plain')) {
        collector.add(observed('x', 'text/plain'));
      }
    }
    expect(collector.responses()).toHaveLength(2);
    expect(collector.dropped).toBe(3);
    // A response that slipped past `wants` is still not kept.
    collector.add(observed('x'));
    expect(collector.responses()).toHaveLength(2);
    expect(collector.dropped).toBe(4);
  });

  it('says of a body of which only the beginning is kept how long it was', () => {
    const collector = new XhrCollector({ content_types: ['*/*'], max_bytes: 10 });
    collector.add({ ...observed('beginning'), size: 5000 });
    collector.add({ ...observed(''), size: 7 });
    // Cut by the engine, and with what follows the cut (F614).
    collector.add({ ...observed('a\u00e4'), body: Buffer.from('a\u00e4').subarray(0, 2), size: 9 });
    collector.add({ ...observed('beginning\u00e4'), size: 5000 });
    expect(collector.responses().map((response) => response.body)).toEqual([
      { bytes: 5000, truncated: true, encoding: 'utf8', data: 'beginning' },
      { bytes: 7, truncated: true, encoding: 'utf8', data: '' },
      { bytes: 9, truncated: true, encoding: 'base64', data: 'YcM=' },
      { bytes: 5000, truncated: true, encoding: 'utf8', data: 'beginning' },
    ]);
  });

  it('counts a response that came after more than any filter keeps, and never lists it', () => {
    const collector = new XhrCollector({ content_types: ['*/*'], max_bytes: 10 });
    collector.add({ ...observed(null), beyond: true });
    expect(collector.responses()).toEqual([]);
    expect(collector.dropped).toBe(1);
  });
});

describe('cutBodies', () => {
  it('leaves the first bodies whole and cuts the later ones, as bytes of their own', () => {
    const whole = Buffer.from('0123456789');
    const records = [
      { body: Buffer.from('first') },
      { body: null },
      { body: whole },
      { body: Buffer.from('last') },
    ];
    cutBodies(records, 15);
    expect(records[2]?.body).toBe(whole);
    expect(records.map(({ body }) => body?.byteLength ?? null)).toEqual([5, null, 10, 0]);
    cutBodies(records, 8);
    expect(records.map(({ body }) => body?.byteLength ?? null)).toEqual([5, null, 3, 0]);
    expect(records[2]?.body?.buffer.byteLength).toBe(3);
  });
});

describe('letGoOfBody', () => {
  it('ends the driver’s own hold on a body, and says nothing where it has none', () => {
    const side: { _contentPromise?: unknown } = { _contentPromise: Promise.resolve('body') };
    const response = { _connection: { toImpl: (of: object) => (of === response ? side : {}) } };
    letGoOfBody(response);
    expect(side._contentPromise).toBeNull();
    const other = {};
    letGoOfBody({ _connection: { toImpl: () => other } });
    expect(other).toEqual({});
    letGoOfBody({});
    letGoOfBody({
      _connection: {
        toImpl: () => {
          throw new Error('disposed');
        },
      },
    });
  });
});

describe('checkBodies', () => {
  const NOT_KNOWN = 'the driver is not the one Kage knows';

  it('takes a driver that keeps a body in the member, and reads anew without it', async () => {
    let reads = 0;
    class Known {
      _contentPromise: unknown = null;
      _finishedPromise = Promise.resolve();
      internalBody(): unknown {
        this._contentPromise ??= this._finishedPromise.then(() => {
          reads += 1;
        });
        return this._contentPromise;
      }
    }
    expect(() => {
      checkBodies(Known);
    }).not.toThrow();
    // Nothing is read for it, not later either.
    await new Promise((resolve) => setImmediate(resolve));
    expect(reads).toBe(0);
  });

  it('refuses a driver that has no such class, method or member', () => {
    class Renamed {
      _body: unknown = null;
      _finishedPromise = Promise.resolve();
      internalBody(): unknown {
        this._body ??= this._finishedPromise.then(() => undefined);
        return this._body;
      }
    }
    class KeepsAnother {
      _contentPromise: unknown = null;
      _kept: unknown = null;
      internalBody(): unknown {
        this._kept ??= {};
        this._contentPromise = this._kept;
        return this._kept;
      }
    }
    for (const responses of [undefined, { prototype: {} }, Renamed, KeepsAnother]) {
      expect(() => {
        checkBodies(responses);
      }).toThrow(NOT_KNOWN);
    }
  });
});

describe('signalAddress', () => {
  it('keeps an address, and of a long one the host and the vendor', () => {
    const query = '?' + 'q'.repeat(MAX_URL_LENGTH);
    const plain = 'https://a.test/app.js?v=1';
    expect(signalAddress(plain)).toBe(plain);
    expect(signalAddress(`https://a.test/app.js${query}`)).toBe('https://a.test/');
    // Wherever in the address it is said.
    const late = `https://a.test/${'p'.repeat(MAX_URL_LENGTH)}/_Incapsula_Resource?x=1`;
    const vendor = `https://js.datadome.co/tags.js${query}`;
    const both = `https://www.google.com/recaptcha/api.js${query}`;
    const signals = (urls: string[]) =>
      challengeSignals(
        { title: null, text: null, scriptUrls: urls, frameUrls: [] },
        { marker: null, resolved: null, waitedMs: 0 },
      );
    const long = [late, vendor, both, `data:text/javascript,${query}`];
    const short = long.map(signalAddress);
    expect(Math.max(...short.map((url) => url.length))).toBeLessThan(100);
    expect(signals(short)).toEqual(signals(long));
    expect(signals(short).vendors).toEqual(['datadome', 'imperva', 'recaptcha']);
  });
});

describe('addressKey', () => {
  it('is the address, and for a long one a short word of its own', () => {
    const long = 'https://a.test/'.padEnd(MAX_URL_LENGTH + 1, 'p');
    expect(addressKey(long.slice(0, -1))).toBe(long.slice(0, -1));
    const key = addressKey(long);
    expect(key.length).toBeLessThan(100);
    expect(isOverlong(key)).toBe(true);
    expect(isOverlong(long)).toBe(false);
    expect(addressKey(key)).toBe(key);
    expect(addressKey(`${long}q`)).not.toBe(key);
  });
});

describe('ArtifactWriter', () => {
  it('writes a file below the root and describes it', async () => {
    const root = await mkdtemp(path.join(tmpdir(), 'kage-artifacts-'));
    const writer = new ArtifactWriter(root);
    const reference = await writer.write(
      'sidecar/ctx-1/shot.png',
      Buffer.from('hello'),
      'image/png',
    );
    expect(reference).toEqual({
      path: 'sidecar/ctx-1/shot.png',
      bytes: 5,
      sha256: '2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824',
      content_type: 'image/png',
    });
    expect(await readFile(path.join(root, 'sidecar', 'ctx-1', 'shot.png'), 'utf8')).toBe('hello');
    // No temporary file is left behind.
    expect(await readdir(path.join(root, 'sidecar', 'ctx-1'))).toEqual(['shot.png']);
  });

  it('leaves nothing of a file that could not be written (F673)', async () => {
    const root = await mkdtemp(path.join(tmpdir(), 'kage-artifacts-'));
    // A folder where the file goes.
    await mkdir(path.join(root, 'ctx', 'shot.png', 'taken'), { recursive: true });
    await expect(
      new ArtifactWriter(root).write('ctx/shot.png', new Uint8Array(4), 'image/png'),
    ).rejects.toThrow();
    expect(await readdir(path.join(root, 'ctx'))).toEqual(['shot.png']);
  });

  it.each([
    '../x',
    'a/../b',
    '/abs',
    'a//b',
    'a/.hidden',
    '',
    'a\\b',
    'a/b c',
    `a/${'b'.repeat(400)}`,
  ])('refuses the path %j', async (relative) => {
    expect(() => artifactSegments(relative)).toThrow(ArtifactPathError);
    await expect(
      new ArtifactWriter('/nonexistent').write(relative, new Uint8Array(), 'x/y'),
    ).rejects.toThrow(ArtifactPathError);
  });
});

describe('identity marks', () => {
  const windows =
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36';
  const mac =
    'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36';
  const linux =
    'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36';

  it('reads the operating system from each place a page can read it', () => {
    expect([windows, mac, linux].map(osOfUserAgent)).toEqual(['windows', 'macos', 'linux']);
    expect(osOfUserAgent('curl/8')).toBeNull();
    expect(['Win32', 'MacIntel', 'Linux x86_64', 'iPhone'].map(osOfPlatform)).toEqual([
      'windows',
      'macos',
      'linux',
      null,
    ]);
    expect(['"Windows"', 'macOS', '"Linux"', 'Android'].map(osOfHintPlatform)).toEqual([
      'windows',
      'macos',
      'linux',
      null,
    ]);
  });

  it('reads browser majors', () => {
    expect(browserMajorOfUserAgent(linux)).toBe(155);
    expect(
      browserMajorOfUserAgent(
        'Mozilla/5.0 (X11; Linux x86_64; rv:152.0) Gecko/20100101 Firefox/152.0',
      ),
    ).toBe(152);
    expect(browserMajorOfUserAgent('curl/8')).toBeNull();
    expect(majorOfVersion('155.0.8059.39')).toBe(155);
    expect(majorOfVersion('')).toBeNull();
    expect(majorOfVersion('x.1')).toBeNull();
  });
});

describe('fingerprint document', () => {
  const document: FingerprintDocument = {
    schema: 1,
    engine: 'chromium',
    generator: 'fingerprint-generator@2.1.88',
    seed: SEED,
    claimed_os: 'linux',
    browser_version: '155.0.8059.39',
    user_agent:
      'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36',
    platform: 'Linux x86_64',
    languages: ['de-DE', 'de', 'en-US', 'en'],
    native: {
      screen: { width: 1920, height: 1080, dpr: 1, color_depth: 24 },
      hardware_concurrency: 8,
    },
    host_bound: ['device_memory', 'webgl'],
    generated: { fingerprint: {}, headers: {} },
  };

  it('is read back unchanged and summarized', () => {
    expect(parseFingerprint(structuredClone(document))).toEqual(document);
    expect(summarize(document)).toEqual({
      engine: 'chromium',
      claimed_os: 'linux',
      browser_version: '155.0.8059.39',
      browser_major: 155,
      user_agent: document.user_agent,
      platform: 'Linux x86_64',
      screen: { width: 1920, height: 1080, dpr: 1, color_depth: 24 },
      hardware_concurrency: 8,
      languages: ['de-DE', 'de', 'en-US', 'en'],
      generator: 'fingerprint-generator@2.1.88',
      seed: SEED,
    });
  });

  it.each([
    ['another schema version', { schema: 2 }, /schema/],
    ['a missing part', { native: undefined }, /native/],
    ['an unknown field', { extra: 1 }, /fingerprint|extra/],
    ['a version that is none', { browser_version: 'latest' }, /browser_version/],
  ])('refuses %s as an invalid request', (_label, change, message) => {
    const error = (() => {
      try {
        parseFingerprint({ ...document, ...change });
        return null;
      } catch (thrown) {
        return thrown as EngineError;
      }
    })();
    expect(error).toBeInstanceOf(EngineError);
    expect(error?.code).toBe('invalid_request');
    expect(error?.message).toMatch(message);
  });

  it('refuses something that is no document at all', () => {
    expect(() => parseFingerprint(null)).toThrow(/not a fingerprint document/);
    expect(() => parseFingerprint('x')).toThrow(EngineError);
  });

  it('moves to a newer browser as an update moves it, and never back', () => {
    const rewrite = (userAgent: string, from: number, to: number) =>
      userAgent.replace(`Chrome/${from}.0.0.0`, `Chrome/${to}.0.0.0`);
    const moved = moveToVersion(document, '156.0.8100.10', rewrite);
    expect(moved.upgraded).toBe(true);
    expect(moved.document).toEqual({
      ...document,
      browser_version: '156.0.8100.10',
      user_agent: document.user_agent.replace('Chrome/155.0.0.0', 'Chrome/156.0.0.0'),
    });
    // Deterministic, and the document it was made from is untouched.
    expect(moveToVersion(document, '156.0.8100.10', rewrite)).toEqual(moved);
    expect(document.browser_version).toBe('155.0.8059.39');
    // Of that version already: the same document, unchanged.
    expect(moveToVersion(moved.document, '156.0.8100.10', rewrite)).toEqual({
      document: moved.document,
      upgraded: false,
    });
    // Another build of the same major: the version moves, the string names the major only.
    const patch = moveToVersion(document, '155.0.8059.50', () => {
      throw new Error('not asked');
    });
    expect(patch.document).toMatchObject({
      browser_version: '155.0.8059.50',
      user_agent: document.user_agent,
    });
    // A browser does not go back, and a version without a major is no version.
    expect(() => moveToVersion(document, '154.0.1.1', rewrite)).toThrow(
      expect.objectContaining({ code: 'browser_major_mismatch' }) as Error,
    );
    expect(() => moveToVersion(document, 'x', rewrite)).toThrow(
      expect.objectContaining({ code: 'internal' }) as Error,
    );
  });
});
