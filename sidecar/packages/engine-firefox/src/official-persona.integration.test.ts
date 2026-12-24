/**
 * Personas of the second generator on the real Camoufox (ADR 0019): what the
 * configuration says is what a page reads, in every window, frame and worker.
 * It needs the pinned build, its model and Xvfb (`just setup-camoufox`) and a
 * user that is not root.
 */
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { mkdtemp } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import { createRequire } from 'node:module';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { ClaimedOs } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type Engine,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder, startTestProxy } from '@kage/engine-core/testing';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { DEFAULT_CAMOUFOX_DIR, createEngine, generatedOf, shownWindow } from './index.js';

const require = createRequire(import.meta.url);

/** Where a page is read: a window, every kind of frame and every kind of worker. */
const FRAMES = ['window', 'iframe', 'other_origin', 'srcdoc', 'blank'] as const;
const WORKERS = ['worker', 'blob_worker', 'shared_worker', 'service_worker'] as const;

interface Reading {
  readonly error?: string;
  readonly fonts: string[];
  readonly voices: { name: string; lang: string; uri: string; local: boolean; default: boolean }[];
  readonly media: { kind: string; label: string }[];
  readonly processors: number;
  readonly platform: string;
  readonly userAgent: string;
  readonly touch: number;
  readonly window: Record<string, number> | null;
  readonly gl: Record<
    'webgl' | 'webgl2',
    { vendor: string; renderer: string; extensions: string[]; formats: number[] } | null
  >;
}

/**
 * Reads one scope. A family is there when text in it is drawn otherwise than
 * in a family nobody has; the fallback is measured again beside every few
 * families, because its glyphs come late (some seconds after a browser
 * starts) and would make every family measured after that look installed.
 */
const READER = `
const TEXTS = ['mmMwWLliI0O&1 The quick brown fox', '漢字かなカナ한국어', 'العربية עברית',
  'हिन्दी தமிழ் ไทย ગુજરાતી', '\\uf021\\uf041\\uf0a7\\uf0fc ✂☎☺', '∑∫√≠≤'];
const GENERIC = ['monospace', 'sans-serif', 'serif'];
const read = async (scope, canvas, families) => {
  const pen = canvas().getContext('2d');
  const look = (family) => JSON.stringify(GENERIC.map((generic) => TEXTS.map((text) => {
    pen.font = '72px "' + family + '", ' + generic;
    const m = pen.measureText(text);
    return [m.width, m.actualBoundingBoxAscent, m.actualBoundingBoxDescent, m.actualBoundingBoxRight,
      m.fontBoundingBoxAscent, m.fontBoundingBoxDescent];
  })));
  const there = [];
  for (let at = 0; at < families.length; ) {
    const some = families.slice(at, at + 25);
    const before = look('Kage No Such Font');
    const drawn = some.map(look);
    // The fallback's glyphs came meanwhile: these families again.
    if (look('Kage No Such Font') !== before) continue;
    there.push(...some.filter((_, index) => drawn[index] !== before));
    at += some.length;
  }
  const { navigator } = scope;
  const voices = async () => {
    const synthesis = scope.speechSynthesis;
    if (!synthesis) return [];
    if (synthesis.getVoices().length === 0) {
      await new Promise((resolve) => { synthesis.onvoiceschanged = resolve; setTimeout(resolve, 3000); });
    }
    return synthesis.getVoices().map((voice) => ({ name: voice.name, lang: voice.lang,
      uri: voice.voiceURI, local: voice.localService, default: voice.default }));
  };
  const gl = (kind) => {
    const context = canvas().getContext(kind);
    if (!context) return null;
    const extensions = context.getSupportedExtensions();
    for (const name of extensions) context.getExtension(name);
    const names = context.getExtension('WEBGL_debug_renderer_info');
    return { extensions, vendor: context.getParameter(names.UNMASKED_VENDOR_WEBGL),
      renderer: context.getParameter(names.UNMASKED_RENDERER_WEBGL),
      formats: [...context.getParameter(34467)] };
  };
  return {
    fonts: there,
    voices: await voices(),
    media: navigator.mediaDevices
      ? (await navigator.mediaDevices.enumerateDevices()).map(({ kind, label }) => ({ kind, label }))
      : [],
    processors: navigator.hardwareConcurrency, platform: navigator.platform,
    userAgent: navigator.userAgent, touch: navigator.maxTouchPoints ?? -1,
    window: scope.document ? Object.fromEntries(['outerWidth', 'outerHeight', 'screenX', 'screenY',
      'devicePixelRatio'].map((key) => [key, scope[key]])
      .concat([['width', scope.screen.width], ['height', scope.screen.height]])) : null,
    gl: { webgl: gl('webgl'), webgl2: gl('webgl2') },
  };
};`;

const page = (
  families: readonly string[],
) => `<!doctype html><meta charset=utf-8><title>read</title>
<body><script>${READER}
const families = ${JSON.stringify(families)};
const post = (name, value) => fetch('/report?' + name, { method: 'POST', body: JSON.stringify(value) });
const attempt = (name, act) => act().then((value) => post(name, value),
  (error) => post(name, { error: String(error) }));
const own = () => read(self, () => document.createElement('canvas'), families);
const as = new URLSearchParams(location.search).get('as');
if (as) attempt(as, own); else attempt('window', own).then(async () => {
  const frame = async (set) => {
    const element = document.createElement('iframe');
    set(element);
    const loaded = new Promise((resolve) => { element.onload = resolve; setTimeout(resolve, 3000); });
    document.body.append(element);
    await loaded;
    return element;
  };
  await frame((f) => { f.src = '/?as=iframe'; });
  await frame((f) => { f.src = 'http://other.localhost:' + location.port + '/?as=other_origin'; });
  for (const [name, set] of [['srcdoc', (f) => { f.srcdoc = '<body>x'; }], ['blank', () => {}]]) {
    const f = await frame(set);
    await attempt(name, () => read(f.contentWindow, () => f.contentDocument.createElement('canvas'), families));
  }
  const answer = (target) => new Promise((resolve, reject) => {
    (target.port ?? target).onmessage = ({ data }) => resolve(data);
    target.onerror = () => reject(new Error('the worker failed'));
  });
  attempt('worker', () => answer(new Worker('/worker.js')));
  attempt('blob_worker', async () => answer(new Worker(URL.createObjectURL(await (await fetch('/worker.js')).blob()))));
  attempt('shared_worker', () => answer(new SharedWorker('/worker.js')));
  attempt('service_worker', async () => {
    const answered = new Promise((resolve) => {
      navigator.serviceWorker.onmessage = ({ data }) => resolve(data);
    });
    await navigator.serviceWorker.register('/worker.js?service');
    (await navigator.serviceWorker.ready).active.postMessage('read');
    return answered;
  });
});
</script>`;

const worker = (families: readonly string[]) => `${READER}
const go = (to) => read(self, () => new OffscreenCanvas(300, 150), ${JSON.stringify(families)})
  .then((value) => to.postMessage(value), (error) => to.postMessage({ error: String(error) }));
if ('clients' in self) {
  self.oninstall = () => skipWaiting();
  self.onactivate = (event) => event.waitUntil(clients.claim());
  self.onmessage = (event) => event.waitUntil(go(event.source));
} else if ('onconnect' in self) self.onconnect = (event) => go(event.ports[0]);
else go(self);`;

let root: string;
let server: Server;
let proxy: Awaited<ReturnType<typeof startTestProxy>>;
let engine: Engine;
let port: number;
/** Every family of either system's list, and what the build has. */
let families: string[];
let readings = new Map<string, Reading>();
let arrived = () => undefined;

beforeAll(async () => {
  const listed = JSON.parse(
    readFileSync(
      path.join(path.dirname(require.resolve('camoufox')), 'data-files/fonts.json'),
      'utf8',
    ),
  ) as Record<string, string[]>;
  const dir = process.env['SIDECAR_CAMOUFOX_DIR'] ?? DEFAULT_CAMOUFOX_DIR;
  const built = execFileSync('fc-scan', ['--format', '%{family}\n', path.join(dir, 'fonts')], {
    maxBuffer: 64 * 1024 * 1024,
  })
    .toString()
    .split(/[\n,]/)
    .filter((name) => name !== '');
  families = [...new Set([...Object.values(listed).flat(), ...built, 'Kage Control'])].sort();

  server = createServer((request, response) => {
    const { pathname, search } = new URL(request.url ?? '/', 'http://localhost');
    if (pathname === '/report') {
      const chunks: Buffer[] = [];
      request.on('data', (chunk: Buffer) => chunks.push(chunk));
      request.on('end', () => {
        readings.set(search.slice(1), JSON.parse(Buffer.concat(chunks).toString()) as Reading);
        response.end();
        arrived();
      });
    } else if (pathname === '/worker.js') {
      response.setHeader('content-type', 'text/javascript');
      response.end(worker(families));
    } else {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end(page(families));
    }
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  port = (server.address() as AddressInfo).port;
  proxy = await startTestProxy({ httpPort: port });
  root = await mkdtemp(path.join(tmpdir(), 'kage-official-'));
  engine = await createEngine({
    personasDir: path.join(root, 'personas'),
    allowCrossOsClaims: false,
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
    personaGenerator: 'camoufox',
  });
}, 60_000);

afterAll(async () => {
  try {
    await engine.close();
    await proxy.stop();
    server.closeAllConnections();
    server.close();
  } finally {
    await removeTempFolder(root);
  }
}, 120_000);

describe('a page reads the persona and nothing else', () => {
  it.each<[ClaimedOs, string, string]>([
    ['windows', 'de-DE', '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac'],
    ['windows', 'fr-FR', '0b6d1f4e8a2c5397b1d3f5a7c9e0b2d4f6a8c0e2b4d6f8a1c3e5a7c9e1b3d5f7'],
  ])(
    '%s in %s: fonts, voices, devices, card and window',
    async (os, locale, seed) => {
      const languages = [locale, locale.slice(0, 2)];
      const { fingerprint } = await engine.generatePersona({
        seed,
        claimed_os: os,
        languages,
        generator: 'camoufox',
        screen: { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 },
      });
      const document = fingerprint as FingerprintDocument;
      const { config, webgl2 } = generatedOf(document);
      readings = new Map();
      const scopes = [...FRAMES, ...WORKERS];
      const all = new Promise<undefined>((resolve) => {
        arrived = () => {
          if (scopes.every((scope) => readings.has(scope))) {
            resolve(undefined);
          }
        };
      });
      const context = await engine.openContext({
        persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
        fingerprint: document,
        proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
        locale,
        languages,
        timezone: 'Europe/Berlin',
        geolocation: null,
        screen: document.native.screen,
        profile_dir: `personas/${locale}`,
      });
      try {
        await context.navigate(
          {
            url: `http://fixture.localhost:${String(port)}/`,
            wait: { until: 'load' },
            capture: {
              dom: false,
              raw: false,
              xhr: null,
              console: false,
              screenshot: null,
              pdf: null,
            },
          },
          {
            artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
            defaultArtifactPrefix: os,
          },
        );
        await all;
      } finally {
        await context.close();
      }

      const fonts = [...(config['fonts'] as string[])].sort();
      const voices = config['voices'] as Record<string, unknown>[];
      const count = (kind: string) => (config[`mediaDevices:${kind}`] as number | undefined) ?? 0;
      for (const scope of scopes) {
        const reading = readings.get(scope);
        expect(reading?.error, scope).toBeUndefined();
        if (reading === undefined) {
          continue;
        }
        expect(reading.fonts, `fonts in ${scope}`).toEqual(fonts);
        expect(reading.processors, scope).toBe(config['navigator.hardwareConcurrency']);
        expect(reading.platform, scope).toBe(config['navigator.platform']);
        expect(reading.userAgent, scope).toBe(document.user_agent);
        for (const [kind, prefix] of [
          ['webgl', 'webGl'],
          ['webgl2', 'webGl2'],
        ] as const) {
          const context = reading.gl[kind];
          if (kind === 'webgl2' && !webgl2) {
            expect(context, `${kind} in ${scope}`).toBeNull();
            continue;
          }
          expect(context, `${kind} in ${scope}`).toEqual({
            vendor: config['webGl:vendor'],
            renderer: config['webGl:renderer'],
            extensions: config[`${prefix}:supportedExtensions`],
            formats: (config[`${prefix}:parameters`] as Record<string, unknown>)['34467'],
          });
        }
        if ((WORKERS as readonly string[]).includes(scope)) {
          continue;
        }
        expect(reading.voices, `voices in ${scope}`).toEqual(
          voices.map((voice) => ({
            name: voice['name'],
            lang: voice['lang'],
            uri: voice['voiceUri'],
            local: voice['isLocalService'],
            default: voice['isDefault'],
          })),
        );
        expect(reading.touch, scope).toBe(config['navigator.maxTouchPoints']);
      }
      const top = readings.get('window');
      // Placed by the rule for every persona's window (F298).
      const shown = shownWindow(config);
      expect(top?.window).toMatchObject({
        outerWidth: shown['window.outerWidth'],
        outerHeight: shown['window.outerHeight'],
        screenX: shown['window.screenX'],
        screenY: shown['window.screenY'],
        width: 1920,
        height: 1080,
        devicePixelRatio: 1,
      });
      // The names of devices are read by no page that was not let at one.
      expect(top?.media.every(({ label }) => label === '')).toBe(true);
      const kinds = top?.media.map(({ kind }) => kind) ?? [];
      expect(kinds.includes('audioinput')).toBe(count('micros') > 0);
      expect(kinds.includes('videoinput')).toBe(count('webcams') > 0);
    },
    180_000,
  );
});
