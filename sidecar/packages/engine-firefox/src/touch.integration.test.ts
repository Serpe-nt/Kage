/**
 * The touch screen of a Windows Firefox persona, on the real Camoufox (F62):
 * what a page, a frame of it and a worker read of it is one machine's. It
 * needs the pinned Camoufox build and Xvfb (`just setup-camoufox`) and a user
 * that is not root.
 */
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { CaptureOptions, FlowEvent } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type Engine,
  type FingerprintDocument,
} from '@kage/engine-core';
import { startTestProxy } from '@kage/engine-core/testing';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { createEngine, generatedOf } from './index.js';

/** What the page, its frame or its worker reads; a worker has the first alone. */
interface Reading {
  readonly points: number | null;
  readonly touch_event?: boolean;
  readonly ontouchstart?: boolean;
  readonly any_coarse?: boolean;
  readonly any_fine?: boolean;
  readonly coarse?: boolean;
  readonly fine?: boolean;
}

const SCOPES = ['page', 'frame', 'worker'] as const;

const report = (scope: string) => `const matches = (query) => matchMedia(query).matches;
fetch('/report?${scope}', { method: 'POST', body: JSON.stringify({
  points: navigator.maxTouchPoints ?? null,
  touch_event: 'TouchEvent' in window, ontouchstart: 'ontouchstart' in window,
  any_coarse: matches('(any-pointer: coarse)'), any_fine: matches('(any-pointer: fine)'),
  coarse: matches('(pointer: coarse)'), fine: matches('(pointer: fine)'),
}) });`;

const WORKER = `fetch('/report?worker', { method: 'POST', body: JSON.stringify({
  points: navigator.maxTouchPoints ?? null }) });`;

const BODIES: Readonly<Record<string, readonly [string, string]>> = {
  '/': [
    'text/html',
    `<!doctype html><meta charset=utf-8><title>touch</title><iframe src="/frame"></iframe>
<script>${report('page')} new Worker('/worker.js');</script>`,
  ],
  '/frame': ['text/html', `<!doctype html><script>${report('frame')}</script>`],
  '/worker.js': ['text/javascript', WORKER],
};

const NO_CAPTURE: CaptureOptions = {
  dom: false,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: null,
};

// Room for a slow shared runner.
describe('the touch screen of a Windows persona (F62)', { timeout: 180_000 }, () => {
  let server: Server;
  let proxy: Awaited<ReturnType<typeof startTestProxy>>;
  let root = '';
  let engine: Engine;
  let port = 0;
  let readings = new Map<string, Reading>();
  let arrived: () => void = () => undefined;

  beforeAll(async () => {
    server = createServer((request, response) => {
      const url = new URL(request.url ?? '/', 'http://localhost');
      if (url.pathname === '/report') {
        const chunks: Buffer[] = [];
        request.on('data', (chunk: Buffer) => chunks.push(chunk));
        request.on('end', () => {
          readings.set(
            url.search.slice(1),
            JSON.parse(Buffer.concat(chunks).toString()) as Reading,
          );
          response.end();
          arrived();
        });
        return;
      }
      const [type, body] = BODIES[url.pathname] ?? ['text/plain', ''];
      response.writeHead(url.pathname in BODIES ? 200 : 404, {
        'content-type': `${type}; charset=utf-8`,
      });
      response.end(body);
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    port = (server.address() as AddressInfo).port;
    proxy = await startTestProxy({ httpPort: port });
    root = await mkdtemp(path.join(tmpdir(), 'kage-touch-firefox-'));
    engine = await createEngine({
      personasDir: path.join(root, 'personas'),
      gl: 'llvmpipe',
      selftestPages: [],
      log: silentLog,
    });
  }, 120_000);

  afterAll(async () => {
    await engine.close();
    await proxy.stop();
    server.closeAllConnections();
    server.close();
    await rm(root, { recursive: true, force: true });
  }, 120_000);

  /** A Windows persona whose device was drawn with this many touch points: none where the document names none. */
  const drawnWith = async (points: number) => {
    for (let n = 0; n < 1000; n += 1) {
      const { fingerprint } = await engine.generatePersona({
        seed: n.toString(16).padStart(64, '0'),
        claimed_os: 'windows',
        languages: ['de-DE', 'de'],
        generator: 'camoufox-js',
      });
      const document = fingerprint as FingerprintDocument;
      if ((generatedOf(document).config['navigator.maxTouchPoints'] ?? 0) === points) {
        return document;
      }
    }
    throw new Error(`no Windows device with ${String(points)} touch points was drawn`);
  };

  const read = async (document: FingerprintDocument, profile: string) => {
    readings = new Map();
    const all = new Promise<void>((resolve) => {
      arrived = () => {
        if (readings.size === SCOPES.length) {
          resolve();
        }
      };
    });
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint: document,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'de-DE',
      languages: ['de-DE', 'de'],
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: document.native.screen,
      profile_dir: `personas/${profile}`,
    });
    try {
      const events: FlowEvent[] = [];
      await context.flow(
        {
          capture: NO_CAPTURE,
          actions: [{ action: 'goto', url: `http://fixture.localhost:${String(port)}/` }],
        },
        {
          artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
          defaultArtifactPrefix: 'touch',
        },
        (event) => events.push(event),
      );
      expect(events.at(-1)).toMatchObject({ type: 'final', ok: true });
      await all;
    } finally {
      await context.close();
    }
    return Object.fromEntries(readings);
  };

  // A drawn 1 or 2 stands for a stored persona too: the rule is the start's.
  it.each([
    [0, 0],
    [1, 5],
    [2, 5],
  ])('drawn with %d touch points, a page reads %d and nothing beside it', async (drawn, shown) => {
    const touch = shown > 0;
    const window: Reading = {
      points: shown,
      touch_event: touch,
      // Off on every desktop Firefox (`dom.w3c_touch_events.legacy_apis.enabled`).
      ontouchstart: false,
      any_coarse: touch,
      any_fine: true,
      // The first pointer of a touch laptop is its touchpad.
      coarse: false,
      fine: true,
    };
    expect(await read(await drawnWith(drawn), `drawn-${String(drawn)}`)).toEqual({
      page: window,
      frame: window,
      // No worker has the property, whatever the machine.
      worker: { points: null },
    });
  });
});
