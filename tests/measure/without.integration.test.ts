/**
 * This commit's engine with a browser whose windows do not send the
 * shortcut's print to a file of its own: a PDF is refused then, and is never
 * another document's (F445). Copied beside the engine's sources by run.sh.
 */
import { mkdtemp } from 'node:fs/promises';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import path from 'node:path';

import {
  ArtifactWriter,
  PrintUnavailable,
  silentLog,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder, startTestProxy } from '@kage/engine-core/testing';
import { expect, it, vi } from 'vitest';

import { createEngine } from './index.js';

vi.mock(import('./host.js'), async (original) => {
  const stock = await original();
  return {
    ...stock,
    // The checksum is of the build this engine asks for, and the program is the other one.
    detectHost: async (dir) => {
      const host = await stock.detectHost(dir);
      return {
        ...host,
        binary: path.join(homedir(), 'camoufox-before', path.basename(host.binary)),
      };
    },
  };
});

it('refuses a PDF, also where the page printed itself', { timeout: 600_000 }, async () => {
  const server = createServer((request, response) => {
    response.writeHead(200, { 'content-type': 'text/html' });
    response.end(
      `<!doctype html><h1>print</h1>${request.url === '/itself' ? '<script>setTimeout(() => window.print(), 200)</script>' : ''}`,
    );
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const proxy = await startTestProxy({ httpPort: (server.address() as AddressInfo).port });
  const root = await mkdtemp(path.join(tmpdir(), 'kage-measure-'));
  const engine = await createEngine({
    personasDir: path.join(root, 'personas'),
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
  });
  try {
    const persona = (
      await engine.generatePersona({
        seed: 'ab'.repeat(32),
        claimed_os: 'windows',
        languages: ['de-DE', 'de', 'en'],
        generator: 'camoufox-js',
        screen: { max_width: 1920, max_height: 1080 },
      })
    ).fingerprint as FingerprintDocument;
    for (let round = 1; round <= 3; round += 1) {
      for (const address of ['plain', 'itself']) {
        const context = await engine.openContext({
          persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
          fingerprint: persona,
          proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
          locale: 'de-DE',
          languages: ['de-DE', 'de', 'en'],
          timezone: 'Europe/Berlin',
          geolocation: null,
          screen: persona.native.screen,
          profile_dir: `personas/${address}${String(round)}`,
        });
        try {
          const came = await context
            .navigate(
              {
                url: `http://print.localhost/${address}`,
                wait: { until: 'load', extra_ms: 1_500 },
                capture: {
                  dom: false,
                  raw: false,
                  xhr: null,
                  console: false,
                  screenshot: null,
                  pdf: {},
                },
              },
              {
                artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
                defaultArtifactPrefix: 'p',
              },
            )
            .then(
              (result) => ({
                pdf: result.pdf,
                kinds: result.capture_notes.map(({ kind }) => kind),
              }),
              (error: unknown) => error,
            );
          console.log(address, round, came instanceof Error ? came.message : came, context.worn);
          if (came instanceof PrintUnavailable) {
            continue;
          }
          expect(came).toEqual({ pdf: null, kinds: ['not_taken'] });
        } finally {
          await context.close();
        }
      }
    }
  } finally {
    await engine.close();
    await proxy.stop();
    server.closeAllConnections();
    server.close();
    await removeTempFolder(root);
  }
});
