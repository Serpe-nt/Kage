/**
 * A page that closes the flow's own tab, on the real Camoufox (F336):
 * Firefox lets a page do so while it is the only one its tab has shown, and
 * quits with its last tab. The flow says what went, not that no element came
 * within a time that had not passed. Which of the two it says is a matter of
 * when the sidecar hears of the quit, and held to in engine-core's
 * `session.test.ts`. It needs the pinned Camoufox build and Xvfb
 * (`just setup-camoufox`) and a user that is not root.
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

/** Closes its tab once the server answers it, which it does when the flow has arrived. */
const PAGE = `<!doctype html><meta charset=utf-8><title>closes</title>
<script>fetch('/arrived').then(() => window.close());</script>`;

// Room for a slow shared runner.
describe('a page that closes the tab of its flow (F336)', { timeout: 180_000 }, () => {
  let server: Server;
  let proxy: Awaited<ReturnType<typeof startTestProxy>>;
  let root = '';
  let engine: Engine;
  let arrive: () => void = () => undefined;
  const arrived = new Promise<void>((resolve) => {
    arrive = resolve;
  });

  beforeAll(async () => {
    server = createServer((request, response) => {
      if (request.url === '/arrived') {
        void arrived.then(() => response.end());
        return;
      }
      response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      response.end(PAGE);
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    proxy = await startTestProxy({ httpPort: (server.address() as AddressInfo).port });
    root = await mkdtemp(path.join(tmpdir(), 'kage-closed-firefox-'));
    engine = await createEngine({
      personasDir: path.join(root, 'personas'),
      allowCrossOsClaims: false,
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

  it('is told by the step it cuts short and by the last page', async () => {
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
      profile_dir: 'personas/closes',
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
            { action: 'wait_for', selector: '#next', timeout_ms: 60_000 },
          ],
        },
        {
          artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
          defaultArtifactPrefix: 'closed',
        },
        (event) => {
          events.push(event);
          arrive();
        },
      );
    } finally {
      await context.close();
    }
    const closed = expect.stringMatching(/^(tab_closed|browser_ended): /) as string;
    expect(events).toMatchObject([
      { type: 'step', action: 'goto', ok: true },
      { type: 'step', action: 'wait_for', ok: false, error: closed },
      {
        type: 'final',
        ok: false,
        result: { dom_html: null, error: { code: 'aborted', message: closed } },
      },
    ]);
  });
});
