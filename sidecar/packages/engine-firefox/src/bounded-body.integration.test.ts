/**
 * The bodies of a real Camoufox's answers, read with bounded memory: from a
 * local server, through the local test proxy. It needs the pinned build and
 * Xvfb (`just setup-camoufox`) and a user that is not root.
 */
import { readFileSync, readdirSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { Readable } from 'node:stream';
import {
  brotliCompressSync,
  constants,
  crc32,
  createGzip,
  gzipSync,
  zstdCompressSync,
} from 'node:zlib';

import type { CaptureOptions, PageResult } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type Engine,
  type EngineContext,
  type FingerprintDocument,
  type OperationEnv,
} from '@kage/engine-core';
import { startTestProxy, type TestProxy } from '@kage/engine-core/testing';
import type { Response } from 'playwright-core';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';

import type { BoundedBodiesParts } from './bounded-body.js';
import type { FirefoxContextParts } from './context.js';
import { createEngine } from './index.js';

vi.setConfig({ testTimeout: 120_000, hookTimeout: 120_000 });

const MB = 1_000_000;
const LINE = '2026-12-24T01:00:00Z info request served path=/articles/7 status=200\n';
const JSON_OF_3_MB = Buffer.from(JSON.stringify(Array.from({ length: 40_000 }, () => LINE)));
const PACKED: Readonly<Record<string, Buffer>> = {
  gzip: gzipSync(JSON_OF_3_MB),
  zstd: zstdCompressSync(JSON_OF_3_MB),
  br: brotliCompressSync(JSON_OF_3_MB, { params: { [constants.BROTLI_PARAM_QUALITY]: 5 } }),
};

/** `bytes` of an ordinary log, between two texts, gzipped as they are made. */
async function log(bytes: number, before = '', after = ''): Promise<Buffer> {
  const chunk = Buffer.from(LINE.repeat(1000));
  const parts = function* () {
    yield Buffer.from(before);
    for (let left = bytes; left > 0; left -= chunk.length) {
      yield chunk.subarray(0, Math.min(left, chunk.length));
    }
    yield Buffer.from(after);
  };
  const packed: Buffer[] = [];
  for await (const part of Readable.from(parts()).pipe(createGzip())) {
    packed.push(part as Buffer);
  }
  return Buffer.concat(packed);
}

/** Gzipped bodies made equally long as sent: the name of the file in the header is as long as is needed. */
function alike(bodies: readonly Buffer[]): Buffer[] {
  const longest = Math.max(...bodies.map(({ length }) => length));
  return bodies.map((body) =>
    Buffer.concat([
      body.subarray(0, 3),
      Buffer.from([8]),
      body.subarray(4, 10),
      Buffer.alloc(longest + 100 - body.length, 'n'),
      Buffer.from([0]),
      body.subarray(10),
    ]),
  );
}

const BEFORE = '<!doctype html><title>Log</title><script type="application/json">';
const NO_CAPTURE: CaptureOptions = {
  dom: false,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: null,
};
const XHR = { content_types: ['application/json'], max_bytes: 5 * MB };
/** Firefox gives a script no JSON of another site that did not permit it; of this type it does. */
const OPEN_TYPE = 'text/javascript';

describe('the bodies of a browser’s answers', () => {
  let server: Server;
  let port: number;
  let proxy: TestProxy;
  let root: string;
  let engine: Engine;
  let env: OperationEnv;
  let document: FingerprintDocument;
  let page = '';
  let turn = 0;
  const pages = new Map<number, Buffer>();
  const logs = new Map<number, Buffer>();
  const warned: Record<string, unknown>[] = [];

  beforeAll(async () => {
    for (const size of [12, 100]) {
      pages.set(size, await log(size * MB, BEFORE, '</script>'));
      logs.set(size, await log(size * MB));
    }
    // As long as sent as another of the same address, and forty times as large.
    const large = await log(40 * MB);
    const twins = alike([gzipSync(LINE.repeat(100)), large]);
    const texts = ['first', 'later'].map((which) => `<!doctype html><title>${which}</title>`);
    const again = `<script type="module">
      if (document.title === 'first') {
        await new Promise((resolve) => setTimeout(resolve, 1200));
        await (await fetch(location.href, { cache: 'reload' })).arrayBuffer();
      }
      document.body.dataset.done = 1;</script><script type="application/json">`;
    const editions = alike(
      await Promise.all(texts.map((text) => log(20 * MB, text + again, '</script>'))),
    );
    // Forty megabytes of gzip's empty blocks before one with two bytes, gzipped again.
    const end = Buffer.alloc(8);
    end.writeUInt32LE(crc32('ok'));
    end.writeUInt32LE(2, 4);
    const twice = gzipSync(
      Buffer.concat([
        Buffer.from('1f8b0800000000000003', 'hex'),
        Buffer.alloc(40 * MB, Buffer.from('000000ffff', 'hex')),
        Buffer.from('010200fdff', 'hex'),
        Buffer.from('ok'),
        end,
      ]),
    );
    const started = new Date().toUTCString();
    server = createServer((request, response) => {
      const url = new URL(request.url ?? '/', 'http://site');
      const size = Number(url.searchParams.get('mb'));
      const send = (type: string, body: Buffer | string, coding?: string) => {
        response.writeHead(200, {
          'content-type': type,
          'cache-control': url.searchParams.get('cache') ?? 'no-store',
          'access-control-allow-origin': '*',
          'content-length': Buffer.byteLength(body),
          ...(coding === undefined ? {} : { 'content-encoding': coding }),
          ...(url.searchParams.has('dated') ? { date: started } : {}),
        });
        response.end(body);
      };
      const json = 'application/json';
      if (url.pathname === '/log.html') {
        send('text/html', pages.get(size) ?? '', 'gzip');
      } else if (url.pathname === '/log') {
        send(json, logs.get(size) ?? '', 'gzip');
      } else if (url.pathname.startsWith('/plain')) {
        send(url.pathname === '/plain' ? json : 'text/html', Buffer.alloc(size * MB, LINE));
      } else if (url.pathname === '/data') {
        const coding = url.searchParams.get('coding') ?? 'gzip';
        if (request.headers['x-held'] === undefined) {
          send(json, PACKED[coding] ?? '', coding);
        } else {
          response.writeHead(200, { 'content-type': json, 'content-encoding': coding });
          response.write(PACKED[coding]?.subarray(0, 200) ?? '');
        }
      } else if (url.pathname.startsWith('/edition')) {
        // Another one each time, as long as the one before.
        if (request.headers['x-held'] !== undefined) {
          return;
        }
        turn += 1;
        send(url.pathname === '/edition' ? json : 'text/html', editions[turn - 1] ?? '', 'gzip');
      } else if (url.pathname === '/twin') {
        // One address for both. Who sends no header gets the small one first.
        turn += 1;
        const which = Number(request.headers['x-twin'] ?? (turn === 1 ? 0 : 1));
        const body = twins[which] ?? '';
        if (url.search === '?held' && which === 0) {
          // All of it, and no end.
          response.writeHead(200, {
            'content-type': OPEN_TYPE,
            'content-encoding': 'gzip',
            'access-control-allow-origin': '*',
          });
          response.write(body);
        } else {
          send(OPEN_TYPE, body, 'gzip');
        }
      } else if (url.pathname === '/hop/twin' && request.headers['x-twin'] === '0') {
        response.writeHead(302, { location: '/hop/twin/favicon.ico' }).end();
      } else if (url.pathname.startsWith('/hop/twin')) {
        send(OPEN_TYPE, twins[url.pathname.endsWith('.ico') ? 0 : 1] ?? '', 'gzip');
      } else if (url.pathname === '/twice') {
        send(json, twice, 'gzip, gzip');
      } else if (url.pathname === '/sent-on') {
        response.writeHead(307, { location: '/data?coding=br&redirected' }).end();
      } else if (url.pathname === '/boxed') {
        response.writeHead(200, {
          'content-type': 'text/html',
          ...(url.search === '?header'
            ? { 'content-security-policy': 'sandbox allow-scripts' }
            : {}),
        });
        response.end(`<!doctype html><title>Boxed</title><script>(async () => {
          const over = new AbortController();
          await fetch('/twin?held', { signal: over.signal });
          await new Promise((resolve) => setTimeout(resolve, 100));
          over.abort();
          await fetch('/twin?held', { mode: 'no-cors' });
          await new Promise((resolve) => setTimeout(resolve, 500));
        })().finally(() => parent.postMessage('done', '*'));</script>`);
      } else if (url.pathname === '/empty') {
        send('text/html', '<!doctype html><title>Empty</title>');
      } else if (url.pathname === '/worker.js') {
        send(
          'text/javascript',
          'onactivate = (event) => event.waitUntil(clients.claim()); onfetch = () => undefined;',
        );
      } else if (url.pathname === '/frame') {
        send(
          'text/html',
          `<script type="module">await (await fetch('/data?coding=br&frame')).text(); parent.postMessage(1);</script>`,
        );
      } else {
        send('text/html', page);
      }
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    port = (server.address() as AddressInfo).port;
    proxy = await startTestProxy({ httpPort: port });
    root = await mkdtemp(path.join(tmpdir(), 'kage-bodies-firefox-'));
    engine = await createEngine({
      personasDir: path.join(root, 'personas'),
      allowCrossOsClaims: false,
      gl: 'llvmpipe',
      selftestPages: [],
      log: { ...silentLog, warn: (fields) => warned.push(fields) },
    });
    env = {
      artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
      defaultArtifactPrefix: 'sidecar/test',
    };
    document = (
      await engine.generatePersona({
        seed: '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac',
        claimed_os: 'windows',
        languages: ['de-DE', 'de', 'en'],
        screen: { min_width: 1600, max_width: 1920, min_height: 900, max_height: 1080 },
        generator: 'camoufox-js',
      })
    ).fingerprint as FingerprintDocument;
  });

  afterAll(async () => {
    await engine.close();
    await proxy.stop();
    server.close();
    await rm(root, { recursive: true, force: true });
  });

  /** A name the browser trusts as it does an https one, so that it asks for every coding. */
  const at = (place: string) => `http://fixture.localhost:${String(port)}${place}`;

  /** Runs in a browser of its own; `asked` are the answers whose body its driver was asked for. */
  async function browser(
    run: (go: Go, asked: string[], rise: () => number, parts: FirefoxContextParts) => Promise<void>,
  ): Promise<void> {
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint: document,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'de-DE',
      languages: ['de-DE', 'de', 'en'],
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: document.native.screen,
      profile_dir: 'personas/bodies',
    });
    const { parts } = context as unknown as { parts: FirefoxContextParts };
    const asked: string[] = [];
    parts.context.on('response', (response: Response) => {
      const own = response.body.bind(response);
      response.body = () => {
        asked.push(new URL(response.url()).pathname);
        return own();
      };
    });
    warned.length = 0;
    // The most memory the browser's own process had, from here on.
    const pid = processOf(parts.printDir);
    const before = memoryOf(pid);
    let most = before;
    const timer = setInterval(() => (most = Math.max(most, memoryOf(pid))), 20);
    try {
      await run(goIn(context), asked, () => most - before, parts);
    } finally {
      clearInterval(timer);
      await context.close();
    }
  }

  type Go = (place: string, capture: Partial<CaptureOptions>, most?: number) => Promise<PageResult>;
  const goIn =
    (context: EngineContext): Go =>
    async (place, capture, most = 10 * MB) => {
      const result = await context.navigate(
        {
          url: new URL(place, at('/')).href,
          wait: {
            until: 'load',
            ...(capture.xhr === undefined ? {} : { selector: 'body[data-done]' }),
          },
          capture: { ...NO_CAPTURE, ...capture },
          max_body_bytes: most,
          timeout_ms: 60_000,
        },
        env,
      );
      expect(result.error).toBeNull();
      return result;
    };

  /** The process of the browser itself, whose pages have others: it is the one that unpacks for its driver. */
  function processOf(printDir: string): number {
    const found = readdirSync('/proc')
      .filter((name) => /^\d+$/.test(name))
      .filter((pid) => {
        try {
          const command = readFileSync(`/proc/${pid}/cmdline`, 'latin1');
          return (
            command.includes('camoufox') &&
            !command.includes('-contentproc') &&
            readFileSync(`/proc/${pid}/environ`, 'latin1').includes(`TMPDIR=${printDir}\0`)
          );
        } catch {
          return false;
        }
      })
      .map(Number)
      .sort((a, b) => memoryOf(b) - memoryOf(a));
    expect(found).not.toEqual([]);
    return found[0] ?? 0;
  }

  function memoryOf(pid: number): number {
    try {
      const status = readFileSync(`/proc/${String(pid)}/status`, 'utf8');
      return Number(/VmRSS:\s+(\d+)/.exec(status)?.[1] ?? 0) * 1024;
    } catch {
      return 0;
    }
  }

  /** A page whose script runs `body` and says when it is done. */
  const scripted = (body: string) =>
    `<!doctype html><title>App</title><body><script type="module">${body}; document.body.dataset.done = 1;</script>`;

  it('take little memory for 100 MB unpacked, and give the beginning where the browser keeps them', async () => {
    await browser(async (go, asked, rise) => {
      const whole = await go('/log.html?mb=100&cache=max-age%3D600', { raw: true });
      expect(whole.raw_body).toMatchObject({
        truncated: true,
        bytes: 100 * MB + BEFORE.length + '</script>'.length,
      });
      expect(whole.raw_body?.data).toHaveLength(10 * MB);
      expect(whole.raw_body?.data.startsWith(BEFORE + LINE)).toBe(true);
      page = scripted("await (await fetch('/log?mb=100&cache=max-age%3D600')).arrayBuffer()");
      const { xhr } = await go('/app', { xhr: XHR });
      expect(xhr.map(({ body }) => [body?.bytes, body?.truncated, body?.data.length])).toEqual([
        [100 * MB, true, 5 * MB],
      ]);
      expect(warned).toEqual([]);
      expect(asked.filter((place) => place.startsWith('/log'))).toEqual([]);
      expect(rise()).toBeLessThan(1000 * MB);
    });
  });

  it('longer as sent than the driver keeps have their beginning where the browser keeps them (F334)', async () => {
    await browser(async (go) => {
      const { raw_body: raw } = await go('/plain.html?mb=20&cache=max-age%3D600', { raw: true });
      expect(raw).toMatchObject({ truncated: true, bytes: 20 * MB });
      expect(raw?.data).toHaveLength(10 * MB);
      page = scripted("await (await fetch('/plain?mb=20&cache=max-age%3D600')).arrayBuffer()");
      const { xhr } = await go('/app', { xhr: XHR });
      expect(xhr.map(({ body }) => [body?.bytes, body?.data.length])).toEqual([[20 * MB, 5 * MB]]);
      expect(warned).toEqual([]);
      expect((await go('/plain.html?mb=20', { raw: true })).raw_body).toBeNull();
      expect(warned).toEqual([{ packed_bytes: 20 * MB, bytes: 20 * MB }]);
    });
  });

  it('are left out at 100 MB unpacked where the browser keeps none, and the page is not', async () => {
    await browser(async (go, asked, rise) => {
      expect((await go('/log.html?mb=100', { raw: true })).raw_body).toBeNull();
      page = scripted("await (await fetch('/log?mb=100', { method: 'POST' })).arrayBuffer()");
      const { xhr } = await go('/app', { xhr: XHR });
      expect(xhr.map(({ status, body }) => [status, body])).toEqual([[200, null]]);
      expect(warned.map(({ bytes }) => bytes)).toEqual([
        100 * MB + BEFORE.length + '</script>'.length,
        100 * MB,
      ]);
      expect(asked.filter((place) => place.startsWith('/log'))).toEqual([]);
      expect(rise()).toBeLessThan(1000 * MB);
    });
  });

  it('are what they were up to 16 MB unpacked, though the browser keeps none', async () => {
    await browser(async (go) => {
      const { raw_body: raw } = await go('/log.html?mb=12', { raw: true });
      expect(raw).toMatchObject({ truncated: true });
      expect(raw?.data).toHaveLength(10 * MB);
      page = scripted("await (await fetch('/log?mb=12')).arrayBuffer()");
      const { xhr } = await go('/app', { xhr: XHR });
      expect(xhr.map(({ body }) => [body?.bytes, body?.data.length])).toEqual([[12 * MB, 5 * MB]]);
      expect(warned).toEqual([]);
    });
  });

  it('are whole in every coding, from the page, a frame and another site, on a page that hides its answers', async () => {
    // It empties the browser's list, lets it hold none, and puts functions of
    // its own in place of every one that could tell of an answer.
    const hides = `
      for (let i = 0; i < 260; i += 1) await fetch('/small?' + i);
      performance.clearResourceTimings();
      performance.setResourceTimingBufferSize(0);
      let told = 0;
      const lie = () => { told += 1; return []; };
      for (const name of ['getEntries', 'getEntriesByType', 'getEntriesByName']) Performance.prototype[name] = lie;
      for (const name of ['observe', 'takeRecords']) PerformanceObserver.prototype[name] = lie;
      window.PerformanceObserver = function () { told += 1; };
      Map.prototype.get = new Proxy(Map.prototype.get, { apply: (f, on, given) => { told += 1; return Reflect.apply(f, on, given); } });
      const names = Object.getOwnPropertyNames(window);`;
    const asks = ['gzip', 'br', 'zstd'].flatMap((coding) => [
      `fetch('/data?coding=${coding}')`,
      `fetch('/data?coding=${coding}', { method: 'POST', body: 'a' })`,
      `fetch('http://api.other.localhost:' + location.port + '/data?coding=${coding}')`,
    ]);
    page = scripted(`
      const frame = document.body.appendChild(document.createElement('iframe'));
      frame.src = '/frame';
      await new Promise((resolve) => addEventListener('message', resolve));
      ${hides}
      for (const answer of await Promise.all([${asks.join()}])) await answer.text();
      await new Promise((resolve) => setTimeout(resolve, 1000));
      const now = Object.getOwnPropertyNames(window); document.title = [told, ...now.filter((name) => !names.includes(name)), ...names.filter((name) => !now.includes(name))].join()`);
    await browser(async (go) => {
      // Twice in one tab, as a flow goes on: the second page is counted anew.
      for (const place of ['/app', '/app?again']) {
        const { xhr, title } = await go(place, { xhr: XHR });
        expect(xhr.map(({ body }) => body?.data.length)).toEqual(
          [...asks, 'the frame’s'].map(() => JSON_OF_3_MB.length),
        );
        // It noticed nothing: none of its functions ran, and no name is new.
        expect(title).toBe('0');
      }
      expect(warned).toEqual([]);
    });
  });

  /** Asks for the small answer of one address, or for the large one of the same length as sent. */
  const TWINS = `
    const twin = (which, given = {}, at = '') =>
      fetch(at + '/twin', { ...given, headers: { 'x-twin': which } }).then((r) => r.arrayBuffer().catch(() => null));
    const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));`;

  it.each([
    { how: 'both at once', script: 'await Promise.all([twin(0), twin(1)]); await twin(1);' },
    {
      how: 'the small one as an answer to OPTIONS',
      script: "await twin(0, { method: 'OPTIONS' }); await twin(1);",
    },
    {
      how: 'the small one in the next document of a frame',
      script: `
        const frame = document.body.appendChild(document.createElement('iframe'));
        const shows = () => new Promise((resolve) => { frame.onload = resolve; frame.src = '/empty?' + Math.random(); });
        await shows();
        frame.contentWindow.fetch('/twin', { headers: { 'x-twin': 1 } }).catch(() => null);
        await pause(150);
        await shows();
        await frame.contentWindow.fetch('/twin', { headers: { 'x-twin': 0 } }).then((r) => r.arrayBuffer());`,
    },
    {
      how: 'the small one behind a redirect the driver is silent about',
      script: "await twin(0, {}, '/hop'); await twin(1, {}, '/hop');",
    },
    {
      how: 'the small one broken off',
      script: `
        const over = new AbortController();
        const small = await fetch('/twin?held', { headers: { 'x-twin': 0 }, signal: over.signal });
        await pause(100);
        over.abort();
        await fetch('/twin?held', { headers: { 'x-twin': 1 } }).then((r) => r.arrayBuffer());`,
    },
    {
      how: 'the small one in the empty document a frame begins with',
      script: `
        const frame = document.body.appendChild(document.createElement('iframe'));
        await frame.contentWindow.fetch('/twin', { headers: { 'x-twin': 0 } }).then((r) => r.arrayBuffer());
        await new Promise((resolve) => { frame.onload = resolve; frame.src = '/empty'; });
        await frame.contentWindow.fetch('/twin', { headers: { 'x-twin': 1 } }).then((r) => r.arrayBuffer());`,
    },
    ...['attribute', 'header'].map((by) => ({
      how: `the small one broken off, the large one hidden from a document sandboxed by its ${by}`,
      script: `
        const frame = document.createElement('iframe');
        if ('${by}' === 'attribute') frame.sandbox = 'allow-scripts';
        const done = new Promise((resolve) => { onmessage = resolve; });
        frame.src = '/boxed?${by}';
        document.body.append(frame);
        await done;`,
    })),
    {
      how: 'the small one asked for to outlive the page',
      script: 'await twin(0, { keepalive: true }); await twin(1);',
    },
    {
      how: 'the small one asked for to outlive the page, the large one hidden',
      script: `
        const other = 'http://api.other.localhost:' + location.port;
        await fetch(other + '/twin', { keepalive: true }).then((r) => r.arrayBuffer());
        await fetch(other + '/twin', { mode: 'no-cors' });`,
    },
    {
      how: 'the large one of another site, its size hidden',
      script: `
        const other = 'http://api.other.localhost:' + location.port;
        await fetch(other + '/twin').then((r) => r.arrayBuffer());
        await fetch(other + '/twin', { mode: 'no-cors' });`,
    },
    {
      how: 'large between two codings, small after them',
      script: "await (await fetch('/twice')).arrayBuffer();",
    },
  ])(
    'are never unpacked whole where a small one speaks for a large one: $how',
    async ({ script }) => {
      page = scripted(`${TWINS}${script}; await pause(500)`);
      turn = 0;
      await browser(async (go, asked, rise) => {
        const xhr = { ...XHR, content_types: ['application/json', OPEN_TYPE] };
        expect((await go('/app', { xhr })).status).toBe(200);
        // Of all of them only the small one may be asked for: forty megabytes
        // are over a gigabyte in the browser.
        expect(asked.filter((place) => place !== '/twin')).toEqual([]);
        expect(asked.length).toBeLessThan(2);
        expect(rise()).toBeLessThan(500 * MB);
      });
    },
  );

  it('end the browser that takes far more memory than was asked for, and no later request', async () => {
    await browser(async (go, _asked, rise, { bodies, context }) => {
      const { guard } = (bodies as unknown as { parts: BoundedBodiesParts }).parts;
      let read: Promise<unknown> = Promise.resolve('nothing was asked for');
      context.on('requestfinished', (request) => {
        if (request.url().includes('/log')) {
          // As if the browser had listed a small one in its place.
          read = guard
            .during(7000, async () => (await request.response())?.body())
            .then(
              () => 'it was unpacked',
              () => 'ended',
            );
        }
      });
      page = scripted(
        "await (await fetch('/log?mb=100')).arrayBuffer(); await new Promise((resolve) => setTimeout(resolve, 20000))",
      );
      await expect(go('/app', { xhr: XHR })).rejects.toThrow(/code: 'aborted'/);
      expect(await read).toBe('ended');
      expect(warned).toContainEqual(expect.objectContaining({ asked_bytes: 7000 }));
      expect(rise()).toBeLessThan(1500 * MB);
    });
    await browser(async (go) => {
      expect((await go('/log.html?mb=12', { raw: true })).raw_body?.data).toHaveLength(10 * MB);
    });
  });

  it('end no second browser on the same site: the page is there without them', async () => {
    page = scripted("await (await fetch('/data?coding=zstd')).text()");
    // Less than any body takes, on a site no other test goes to.
    const place = `http://heavy.localhost:${String(port)}/app`;
    const limits = { base: 1 * MB, each: 0, most: 0 };
    const strict = ({ bodies }: FirefoxContextParts) => {
      const { guard } = (bodies as unknown as { parts: BoundedBodiesParts }).parts;
      Object.assign((guard as unknown as { parts: object }).parts, { limits });
    };
    const ended = () => warned.filter((fields) => 'asked_bytes' in fields);
    await browser(async (go, _asked, _rise, parts) => {
      strict(parts);
      await expect(go(place, { xhr: XHR })).rejects.toThrow(/code: 'aborted'/);
      expect(ended()).toHaveLength(1);
    });
    await browser(async (go, _asked, _rise, parts) => {
      strict(parts);
      const { status, xhr } = await go(place, { xhr: XHR });
      expect([status, xhr.map(({ body }) => body)]).toEqual([200, [null]]);
      expect(ended()).toEqual([]);
    });
  });

  it('are never an older or a newer one of the same address and length', async () => {
    const first = '<!doctype html><title>first';
    const beginning = (body: { data: string } | null | undefined) =>
      body?.data.slice(0, first.length);
    await browser(async (go) => {
      turn = 0;
      page = scripted(`
        const get = async (cache) => {
          await (await fetch('/edition?cache=max-age%3D600', { cache })).arrayBuffer();
          await new Promise((resolve) => setTimeout(resolve, 1500));
        };
        await get('default'); await get('default'); await get('no-store')`);
      const { xhr } = await go('/app', { xhr: XHR });
      // The second one came from the cache, the third from the site, and is kept nowhere.
      expect(xhr.map(({ body }) => beginning(body))).toEqual([first, first, undefined]);
      expect(turn).toBe(2);
    });
    await browser(async (go) => {
      turn = 0;
      // By the time its body is read, the page has had the browser fetch it anew.
      const { raw_body } = await go('/edition.html?cache=max-age%3D600', { raw: true, xhr: XHR });
      expect(turn).toBe(2);
      expect(beginning(raw_body) ?? first).toBe(first);
      // Shown again, it is the one the browser keeps.
      const shown = await go('/edition.html?cache=max-age%3D600', { raw: true, xhr: XHR });
      expect(turn).toBe(2);
      expect(beginning(shown.raw_body)).toBe('<!doctype html><title>later');
    });
    await browser(async (go) => {
      turn = 0;
      // One that never ended may have made any later entry, until its tab is closed.
      page = scripted(`
        void fetch('/edition?cache=max-age%3D600&anew', { headers: { 'x-held': 1 }, cache: 'no-store' });
        await new Promise((resolve) => setTimeout(resolve, 200))`);
      await go('/app', { xhr: XHR });
      page = scripted(`
        await new Promise((resolve) => setTimeout(resolve, 1200));
        await (await fetch('/edition?cache=max-age%3D600&anew')).arrayBuffer()`);
      const { xhr } = await go('/app', { xhr: XHR });
      expect(xhr.map(({ body }) => beginning(body))).toEqual([first]);
      expect(turn).toBe(1);
    });
    await browser(async (go) => {
      turn = 0;
      // The browser keeps one for requests with cookies and one for those
      // without. All but the first and one of the pair are answered by the
      // latter, whose file is not finished for some seconds.
      page = scripted(`
        const get = (credentials) => fetch('/edition?cache=max-age%3D9000&dated', { credentials });
        await (await get('include')).arrayBuffer();
        await new Promise((resolve) => setTimeout(resolve, 1500));
        const both = [get('omit'), get('omit')];
        for (const one of both) await (await one).arrayBuffer();
        for (let nth = 0; nth < 3; nth += 1) {
          await new Promise((resolve) => setTimeout(resolve, 1500));
          await (await get('omit')).arrayBuffer();
        }`);
      const { xhr } = await go('/app', { xhr: XHR });
      expect(turn).toBe(2);
      const later = '<!doctype html><title>later';
      // The browser may not have finished its entry in time: there is no body then.
      expect(xhr.map(({ body }, at) => beginning(body) ?? (at === 0 ? '' : later))).toEqual([
        first,
        ...Array.from({ length: 5 }, () => later),
      ]);
    });
  });

  it('are there after a redirect, a request that broke off and a worker of the site', async () => {
    page = scripted(`
      await (await fetch('/sent-on')).text();
      const over = new AbortController();
      const held = await fetch('/data?coding=br&broken', { headers: { 'x-held': 1 }, signal: over.signal });
      // Broken off once something of it was read: before that the browser lists no size of it.
      await held.body.getReader().read();
      over.abort();
      await (await fetch('/data?coding=br&broken')).text();
      await navigator.serviceWorker.register('/worker.js');
      await new Promise((resolve) => {
        if (navigator.serviceWorker.controller) resolve();
        navigator.serviceWorker.oncontrollerchange = resolve;
      });
      await (await fetch('/data?coding=br&direct')).text()`);
    await browser(async (go) => {
      const { xhr } = await go('/app', { xhr: XHR });
      const last = xhr.map(({ url, body }) => [new URL(url).search, body?.data.length]);
      expect(last).toContainEqual(['?coding=br&redirected', JSON_OF_3_MB.length]);
      expect(last).toContainEqual(['?coding=br&broken', JSON_OF_3_MB.length]);
      expect(last).toContainEqual(['?coding=br&direct', JSON_OF_3_MB.length]);
    });
  });
});
