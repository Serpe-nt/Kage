/**
 * Where a Firefox persona's window is, on the real Camoufox (F298): what a
 * page reads of the window's place and size, and where its mouse events say
 * they happened, are one window's, in the page and in a frame of it. A part
 * of the parity suite's Firefox side, in a file of its own. It needs the
 * pinned Camoufox build and Xvfb (`just setup-camoufox`) and a user that is
 * not root.
 */
import { mkdtemp } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { CaptureOptions, ClaimedOs, FlowEvent } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type Engine,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder, startTestProxy } from '@kage/engine-core/testing';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { createEngine, generatedOf } from './index.js';

/** What one window, the page's or its frame's, says at its first mouse movement. */
interface Reading {
  readonly position: readonly [number, number];
  /** Where the content begins on the screen. */
  readonly content: readonly [number, number];
  readonly outer: readonly [number, number];
  readonly inner: readonly [number, number];
  readonly screen: readonly [number, number];
  /** The mouse on the screen and in the content. */
  readonly mouse: readonly [number, number];
  readonly client: readonly [number, number];
  /** Where the page's frame begins in it; `null` in the frame itself. */
  readonly frame: readonly [number, number] | null;
}

/** The page and, with `?frame`, the frame in it: each reports once, at a person's first movement in it. */
const page = (framed: boolean) => `<!doctype html><meta charset=utf-8><title>place</title>
<body style="margin:0"><p id=here style="height:60px">here</p>
${framed ? '' : '<iframe id=frame src="/?frame" width=300 height=200></iframe>'}
<script>
addEventListener('mousemove', (event) => {
  if (!event.isTrusted) return;
  const frame = document.getElementById('frame');
  const box = frame?.getBoundingClientRect();
  fetch('/report?${framed ? 'frame' : 'page'}', { method: 'POST', body: JSON.stringify({
    position: [screenX, screenY], content: [mozInnerScreenX, mozInnerScreenY],
    outer: [outerWidth, outerHeight], inner: [innerWidth, innerHeight],
    screen: [screen.width, screen.height],
    mouse: [event.screenX, event.screenY], client: [event.clientX, event.clientY],
    frame: box ? [box.left + frame.clientLeft, box.top + frame.clientTop] : null,
  }) });
}, { once: true });
</script>`;

const NO_CAPTURE: CaptureOptions = {
  dom: false,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: null,
};

// Room for a slow shared runner.
describe('where the window of a persona is (F298)', { timeout: 180_000 }, () => {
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
      response.writeHead(url.pathname === '/' ? 200 : 404, {
        'content-type': 'text/html; charset=utf-8',
      });
      response.end(url.pathname === '/' ? page(url.searchParams.has('frame')) : '');
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    port = (server.address() as AddressInfo).port;
    proxy = await startTestProxy({ httpPort: port });
    root = await mkdtemp(path.join(tmpdir(), 'kage-place-firefox-'));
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

  const generate = async (
    claimed_os: ClaimedOs,
    width: number,
    height: number,
    seed = 'ab'.repeat(32),
  ) =>
    (
      await engine.generatePersona({
        seed,
        claimed_os,
        languages: ['de-DE', 'de'],
        generator: 'camoufox-js',
        screen: { min_width: width, max_width: width, min_height: height, max_height: height },
      })
    ).fingerprint as FingerprintDocument;

  /** A persona whose device was recorded with its window away from the origin: the others prove nothing. */
  const recordedElsewhere = async (os: ClaimedOs, width: number, height: number) => {
    for (let n = 0; n < 100; n += 1) {
      const document = await generate(os, width, height, n.toString(16).padStart(64, '0'));
      if (generatedOf(document).config['window.screenX'] !== 0) {
        return document;
      }
    }
    throw new Error(`no ${os} device of ${width}x${height} has its window away from the origin`);
  };

  /** Moves the mouse into the page and into its frame, and returns what each said. */
  const read = async (document: FingerprintDocument, profile: string) => {
    readings = new Map();
    const both = new Promise<void>((resolve) => {
      arrived = () => {
        if (readings.size === 2) {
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
          actions: [
            { action: 'goto', url: `http://fixture.localhost:${String(port)}/` },
            { action: 'hover', selector: '#here' },
            { action: 'hover', selector: '#frame' },
          ],
        },
        {
          artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
          defaultArtifactPrefix: 'place',
        },
        (event) => events.push(event),
      );
      expect(events.at(-1)).toMatchObject({ type: 'final', ok: true });
      await both;
    } finally {
      await context.close();
    }
    const top = readings.get('page');
    const frame = readings.get('frame');
    if (!top?.frame || frame === undefined) {
      throw new Error('the page and its frame did not both report');
    }
    return { top, frame, begins: top.frame };
  };

  /** One window's: the place, the mouse and the size agree, in the page and in its frame. */
  const agree = ({ top, frame, begins }: Awaited<ReturnType<typeof read>>) => {
    for (const axis of [0, 1] as const) {
      // The content begins inside the window that is where it says it is.
      const before = top.content[axis] - top.position[axis];
      expect(before).toBeGreaterThanOrEqual(0);
      expect(before).toBeLessThanOrEqual(top.outer[axis] - top.inner[axis]);
      expect(frame.position[axis]).toBe(top.position[axis]);
      expect(frame.content[axis]).toBeCloseTo(top.content[axis] + begins[axis], 0);
      // A mouse event happened where the content is.
      for (const reading of [top, frame]) {
        expect(reading.mouse[axis] - reading.client[axis]).toBeCloseTo(reading.content[axis], 0);
      }
      // Neither the page nor the window is larger than the screen.
      expect(top.inner[axis]).toBeLessThanOrEqual(top.screen[axis]);
      expect(top.outer[axis]).toBeLessThanOrEqual(top.screen[axis]);
    }
  };

  it.each<[ClaimedOs, number, number]>([
    ['windows', 1600, 900],
    ['windows', 2560, 1440],
    ['macos', 3440, 1440],
  ])('%s, %d x %d: place, mouse and size are one window’s', async (os, width, height) => {
    const document = await recordedElsewhere(os, width, height);
    const reading = await read(document, `${os}-${String(width)}`);
    expect(reading.top.screen).toEqual([width, height]);
    agree(reading);
  });

  it('holds from the next start of a persona that ran before with another window', async () => {
    const document = await generate('windows', 1600, 900);
    const generated = generatedOf(document);
    const smaller: FingerprintDocument = {
      ...document,
      generated: {
        ...generated,
        config: { ...generated.config, 'window.outerWidth': 1300, 'window.outerHeight': 700 },
      },
    };
    const before = await read(smaller, 'ran-before');
    expect(before.top.outer).toEqual([1300, 700]);
    // The profile has kept that window; the persona's is another.
    const after = await read(document, 'ran-before');
    expect(after.top.outer).toEqual([1600, 900]);
    agree(after);
  });
});
