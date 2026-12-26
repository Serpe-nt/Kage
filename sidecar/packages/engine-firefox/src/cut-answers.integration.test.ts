/**
 * An answer whose connection ended before its head was whole, on the real
 * Camoufox (F516): Firefox takes the head as far as it came and shows an
 * empty page. The suite both engines share has the pages that broke off
 * later; its proxy parses what it relays, and would hold half a head back.
 * It needs the pinned Camoufox build and Xvfb (`just setup-camoufox`) and a
 * user that is not root.
 */
import { mkdtemp } from 'node:fs/promises';
import { createServer, type AddressInfo, type Server } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import {
  ArtifactWriter,
  silentLog,
  type Engine,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder } from '@kage/engine-core/testing';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { createEngine } from './index.js';

const PAGE = '<!doctype html><title>Whole</title><p>whole</p>';

const HEAD = 'HTTP/1.1 200 OK\r\nDate: Sat, 26 Dec 2026 00:00:00 GMT\r\nServer: a\r\n';

/** What is sent for each address, before the connection ends in good order: the head breaks off. */
const CUT: Readonly<Record<string, string>> = {
  '/in-a-value': `${HEAD}Content-Type: text/ht`,
  '/in-a-value-after-cookies': `${HEAD}Set-Cookie: a=1\r\nSet-Cookie: b=2\r\nContent-Type: text/ht`,
  '/after-a-line': 'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n',
};

/** Empty pages: their heads are whole, in whatever way they are written (F612). */
const EMPTY: Readonly<Record<string, string>> = {
  '/empty': 'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n',
  '/two-cookies': `${HEAD}Set-Cookie: a=1\r\nSet-Cookie: b=2\r\nConnection: close\r\n\r\n`,
  '/two-of-vary': `${HEAD}Vary: Accept\r\nVary: Cookie\r\nConnection: close\r\n\r\n`,
  '/two-types': `${HEAD}Content-Type: text/html\r\nContent-Type: text/html\r\n\r\n`,
  '/a-line-without-the-space': `${HEAD}X-Page:none\r\nConnection: close\r\n\r\n`,
  '/no-spaces': 'HTTP/1.1 200 OK\r\nServer:a\r\nConnection:close\r\n\r\n',
  '/line-feeds': `${HEAD}Connection: close\r\n\r\n`.replaceAll('\r', ''),
  '/line-feeds-and-two-lines': 'HTTP/1.1 200 OK\nServer: a\nConnection: close\n\n',
  '/line-feeds-and-a-length': 'HTTP/1.1 200 OK\nServer: a\nContent-Length: 0\n\n',
  '/no-reason': 'HTTP/1.1 200\r\nServer: a\r\nConnection: close\r\n\r\n',
  '/a-blank-at-the-end': `${HEAD}X-Page: none \r\nConnection: close\r\n\r\n`,
  // Firefox leaves the line out, as it does others: nobody can tell (F612).
  '/in-a-name': `${HEAD}Content-Ty`,
};

const ANSWERS: Readonly<Record<string, string>> = {
  ...CUT,
  ...EMPTY,
  // Its end is its connection's, and it came.
  '/whole': `HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n${PAGE}`,
};

// Room for a slow shared runner.
describe('an answer whose head broke off (F516)', { timeout: 180_000 }, () => {
  /** The persona's proxy, which answers in the site's place, byte for byte. */
  let proxy: Server;
  let root = '';
  let engine: Engine;

  beforeAll(async () => {
    proxy = createServer((socket) => {
      socket.on('error', () => undefined);
      socket.once('data', (asked) => {
        const target = /^GET http:\/\/half\.kage\.test(\/\S*)/.exec(asked.toString('latin1'))?.[1];
        socket.end(ANSWERS[target ?? ''] ?? 'HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n');
      });
    });
    await new Promise<void>((resolve) => proxy.listen(0, '127.0.0.1', resolve));
    root = await mkdtemp(path.join(tmpdir(), 'kage-cut-firefox-'));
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
      proxy.close();
    } finally {
      await removeTempFolder(root);
    }
  }, 120_000);

  it('is no empty page, and an empty page is one', async () => {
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
      proxy: {
        server: `http://127.0.0.1:${String((proxy.address() as AddressInfo).port)}`,
        username: 'persona-user',
        password: 'persona-pass',
      },
      locale: 'en-US',
      languages,
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: (fingerprint as FingerprintDocument).native.screen,
      profile_dir: 'personas/cut',
    });
    const visit = (at: string) =>
      context.navigate(
        {
          url: `http://half.kage.test${at}`,
          wait: { until: 'load' },
          timeout_ms: 30_000,
          capture: {
            dom: true,
            raw: true,
            xhr: null,
            console: false,
            screenshot: null,
            pdf: null,
          },
        },
        {
          artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
          defaultArtifactPrefix: 'cut',
        },
      );
    try {
      const became: Record<string, string> = {};
      for (const at of [...Object.keys(CUT), ...Object.keys(EMPTY)]) {
        const { status, error, dom_html, raw_body } = await visit(at);
        became[at] = error?.code ?? `ok ${String(status)}`;
        if (error !== null) {
          expect({ dom_html, raw_body }, at).toEqual({ dom_html: null, raw_body: null });
        }
      }
      expect(became).toEqual({
        ...Object.fromEntries(Object.keys(CUT).map((at) => [at, 'navigation_failed'])),
        ...Object.fromEntries(Object.keys(EMPTY).map((at) => [at, 'ok 200'])),
      });
      const whole = await visit('/whole');
      expect(whole.error).toBeNull();
      expect(whole.dom_html).toContain('<p>whole</p>');
    } finally {
      await context.close();
    }
  });
});
