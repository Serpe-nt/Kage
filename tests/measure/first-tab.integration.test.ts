/**
 * What the proxy sees of a Chrome that Kage starts, up to its first page and
 * after it, and what that page reads of its window (F64). Copied beside the
 * engine's sources by run.sh, which runs it with the engine as it was and as
 * it is. The proxy is this file: it answers for the test's own host itself,
 * refuses every other, and writes down who asked for what, and when.
 */
import { appendFileSync } from 'node:fs';
import { mkdtemp } from 'node:fs/promises';
import http from 'node:http';
import type { AddressInfo, Socket } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { FlowEvent } from '@kage/contract';
import {
  ArtifactWriter,
  X11Connection,
  X11Input,
  silentLog,
  type Engine,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder } from '@kage/engine-core/testing';
import { afterAll, beforeAll, it } from 'vitest';

import { createEngine } from './index.js';

const { MEASURE_OUT = '', MEASURE_ROUND = '', MEASURE_VARIANT = '' } = process.env;
const LANGUAGES = ['de-DE', 'de', 'en'];
const HOST = 'first.localhost';

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Something that reached the proxy: a CONNECT, or a request of plain http. */
interface Ask {
  readonly at: number;
  readonly kind: 'tunnel' | 'request' | 'direct';
  readonly what: string;
}

const asks: Ask[] = [];
const told = new Map<string, unknown>();
const sockets = new Set<Socket>();

const PAGE = `<!doctype html><html lang="de"><head><meta charset="utf-8"><title>Seite</title><script>
const events = [];
const window_ = () => ({
  focused: document.hasFocus(), visible: document.visibilityState, history: history.length,
  inner: innerWidth + 'x' + innerHeight, outer: outerWidth + 'x' + outerHeight, at: screenX + ',' + screenY,
  screen: [screen.width, screen.height, screen.availWidth, screen.availHeight, devicePixelRatio].join(),
  mode: ['browser', 'fullscreen', 'standalone', 'minimal-ui'].filter((mode) => matchMedia('(display-mode: ' + mode + ')').matches).join(),
  fullscreen: [document.fullscreenEnabled, document.fullscreenElement !== null].join(),
  bars: [locationbar, menubar, personalbar, scrollbars, statusbar, toolbar].map((bar) => bar.visible).join(),
  opener: window.opener !== null, name: window.name, activation: navigator.userActivation.hasBeenActive,
});
const first = window_();
for (const type of ['keydown', 'keyup', 'focus', 'blur', 'resize', 'visibilitychange', 'pageshow', 'pointermove', 'mousemove'])
  addEventListener(type, (event) => { events.push(event.key ? type + ' ' + event.key : type); }, true);
setInterval(() => { navigator.sendBeacon('/report' + location.pathname, JSON.stringify({ first, now: window_(), events })); }, 250);
</script></head><body><h1>Seite</h1></body></html>`;

let site: http.Server;
let engine: Engine;
let root = '';
let persona: FingerprintDocument;
let port = 0;

beforeAll(async () => {
  site = http.createServer((request, response) => {
    const raw = request.url ?? '';
    const direct = raw.startsWith('/');
    const url = new URL(raw, 'http://direct.invalid');
    const chunks: Buffer[] = [];
    request.on('error', () => undefined);
    request.on('data', (chunk: Buffer) => chunks.push(chunk));
    if (!direct && url.hostname === HOST && url.pathname.startsWith('/report/')) {
      request.on('end', () => {
        told.set(url.pathname.slice('/report'.length), JSON.parse(Buffer.concat(chunks).toString()));
        response.writeHead(204).end();
      });
      return;
    }
    asks.push({ at: Date.now(), kind: direct ? 'direct' : 'request', what: raw });
    if (direct || url.hostname !== HOST) {
      response.writeHead(403).end();
    } else if (url.pathname === '/favicon.ico') {
      response.writeHead(404).end();
    } else {
      response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(PAGE);
    }
  });
  site.on('connection', (socket) => {
    sockets.add(socket);
    socket.on('error', () => undefined);
    socket.once('close', () => sockets.delete(socket));
  });
  site.on('connect', (request: http.IncomingMessage, socket: Socket) => {
    socket.on('error', () => undefined);
    asks.push({ at: Date.now(), kind: 'tunnel', what: request.url ?? '' });
    socket.end('HTTP/1.1 403 Forbidden\r\n\r\n');
  });
  await new Promise<void>((resolve) => {
    site.listen(0, '127.0.0.1', resolve);
  });
  port = (site.address() as AddressInfo).port;
  root = await mkdtemp(path.join(tmpdir(), 'kage-measure-'));
  engine = await createEngine({
    personasDir: path.join(root, 'personas'),
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
  });
  persona = (
    await engine.generatePersona({
      seed: 'ab'.repeat(32),
      claimed_os: 'linux',
      languages: LANGUAGES,
      generator: null,
      screen: { min_width: 1600, max_width: 1920, min_height: 900, max_height: 1080 },
    })
  ).fingerprint as FingerprintDocument;
}, 180_000);

afterAll(async () => {
  await engine.close();
  for (const socket of sockets) {
    socket.destroy();
  }
  await new Promise((resolve) => site.close(resolve));
  await removeTempFolder(root);
}, 120_000);

/** One start of the browser, its first page after `idleMs`, and its second. */
async function measure(name: string, profile: string, idleMs: number): Promise<void> {
  const began = Date.now();
  const context = await engine.openContext({
    persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
    fingerprint: persona,
    proxy: { server: `http://127.0.0.1:${String(port)}`, username: 'user', password: 'pass' },
    locale: 'de-DE',
    languages: LANGUAGES,
    timezone: 'Europe/Berlin',
    geolocation: null,
    screen: persona.native.screen,
    profile_dir: `personas/${profile}`,
  });
  const opened = Date.now();
  const inside = context as unknown as {
    readonly parts: { readonly display: string; readonly context: { pages(): readonly unknown[] } };
  };
  const tabs = inside.parts.context.pages().length;
  const errors: string[] = [];
  const windows: unknown[] = [];
  const pages: unknown[] = [];
  const went: number[] = [];
  const display = await X11Connection.connect(inside.parts.display);
  const input = await X11Input.open(inside.parts.display);
  try {
    const look = async () => {
      const shown: string[] = [];
      for (const window of await display.queryTree(display.setup.root)) {
        const state = await display.windowState(window).catch(() => null);
        if (state?.viewable === true) {
          const { x, y, width, height, overrideRedirect } = state;
          shown.push(`${String(width)}x${String(height)}+${String(x)}+${String(y)}${overrideRedirect ? ' menu' : ''}`);
        }
      }
      windows.push(shown);
    };
    await look();
    await sleep(idleMs);
    for (const which of ['first', 'second']) {
      const page = `/${MEASURE_VARIANT}/${name.replaceAll(' ', '-')}/${which}`;
      went.push(Date.now());
      await context.flow(
        {
          behavior: { seed: '1'.repeat(64), typos: false },
          actions: [{ action: 'goto', url: `http://${HOST}${page}` }],
          capture: { dom: false, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
          timeout_ms: 60_000,
        },
        {
          artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
          defaultArtifactPrefix: 'measure',
        },
        (event: FlowEvent) => {
          if (event.type === 'step' && event.error !== null) {
            errors.push(event.error);
          }
        },
      );
      await sleep(2500);
      // Not a letter: in the address bar it would ask the search engine.
      await input.keyDown('F9');
      await input.flush();
      await sleep(60);
      await input.keyUp('F9');
      await input.flush();
      await sleep(1000);
      await look();
      pages.push(told.get(page) ?? null);
    }
  } catch (error) {
    errors.push(String(error));
  } finally {
    await input.close();
    display.close();
    await context.close();
  }
  appendFileSync(
    MEASURE_OUT,
    `${JSON.stringify({
      variant: MEASURE_VARIANT,
      round: Number(MEASURE_ROUND),
      name,
      opening: opened - began,
      went: went.map((at) => at - opened),
      tabs,
      windows,
      pages,
      errors,
      asks: asks.filter(({ at }) => at >= began).map((ask) => ({ ...ask, at: ask.at - opened })),
    })}\n`,
  );
}

it('measures', async () => {
  await measure('at once', 'one', 0);
  // The same persona's next start.
  await measure('returned', 'one', 0);
  await measure('after 20 s', 'two', 20_000);
}, 600_000);
