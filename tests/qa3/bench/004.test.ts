// try: a sidecar test with a real browser
// package: engine-firefox
// limit: 10m
// expect: passed
/**
 * The file goes to `sidecar/packages/engine-firefox/src/`: what it imports is
 * as beside that package's own tests. engine-chromium is driven the same way.
 */
import { mkdtemp } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { FlowEvent } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type Engine,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder, startTestProxy } from '@kage/engine-core/testing';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { createEngine } from './index.js';

const PAGE = `<!doctype html><meta charset=utf-8><title>Mine</title><h1>Mine</h1>
<script>setTimeout(() => { document.body.insertAdjacentHTML('beforeend', '<p id=late>came later</p>'); }, 1500);</script>`;

// Room for a slow shared runner.
describe('a page whose content comes late', { timeout: 180_000 }, () => {
  let server: Server;
  let proxy: Awaited<ReturnType<typeof startTestProxy>>;
  let root = '';
  let engine: Engine;

  beforeAll(async () => {
    server = createServer((_request, response) => {
      response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      response.end(PAGE);
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    proxy = await startTestProxy({ httpPort: (server.address() as AddressInfo).port });
    root = await mkdtemp(path.join(tmpdir(), 'kage-qa3-'));
    engine = await createEngine({
      personasDir: path.join(root, 'personas'),
      gl: 'llvmpipe',
      selftestPages: [],
      log: silentLog,
    });
  }, 120_000);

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

  it('is waited for, and is in the document', async () => {
    const screen = { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 };
    const languages = ['en-US', 'en'];
    const { fingerprint } = await engine.generatePersona({
      seed: 'ab'.repeat(32),
      claimed_os: 'linux',
      languages,
      generator: 'camoufox-js',
      screen,
    });
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'en-US',
      languages,
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: (fingerprint as FingerprintDocument).native.screen,
      profile_dir: 'personas/late',
    });
    const events: FlowEvent[] = [];
    try {
      await context.flow(
        {
          capture: {
            dom: true,
            raw: false,
            xhr: null,
            console: false,
            screenshot: null,
            pdf: null,
          },
          actions: [
            { action: 'goto', url: 'http://fixture.kage.test/' },
            { action: 'wait_for', selector: '#late', timeout_ms: 60_000 },
          ],
        },
        {
          artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
          defaultArtifactPrefix: 'late',
        },
        (event) => {
          events.push(event);
        },
      );
    } finally {
      await context.close();
    }
    expect(events).toMatchObject([
      { type: 'step', action: 'goto', ok: true },
      { type: 'step', action: 'wait_for', ok: true },
      { type: 'final', ok: true, result: { dom_html: expect.stringContaining('came later') as string } },
    ]);
  });
});
