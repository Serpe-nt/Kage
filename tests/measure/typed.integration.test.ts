/**
 * What a page and its server see of an address a person types, and of Kage's
 * own way to a page (F64). Copied beside an engine's sources by run.sh.
 *
 * - `S`: the stock browser as a person starts it: no driver, no debugging port.
 * - `B`: the build and the switches or preferences Kage starts, no driver.
 * - `K`: Kage as it is: a flow's `goto`.
 * - `H`: Kage's browser with its driver there, the address typed on its display.
 *
 * The keys of S, B and H are pressed the same way, through the display. The
 * proxy of all four is this file: it answers for the test's own hosts itself,
 * refuses every other, and writes down who asked for what, and when.
 */
import { spawn } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import http from 'node:http';
import type { AddressInfo, Socket } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { FlowEvent } from '@kage/contract';
import {
  ArtifactWriter,
  DisplayPool,
  X11Input,
  focusTopWindow,
  keyboardLayoutOf,
  silentLog,
  type Engine,
  type EngineContext,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder } from '@kage/engine-core/testing';
import { afterAll, beforeAll, it } from 'vitest';

import * as own from './index.js';

const { MEASURE_ENGINE = '', MEASURE_OUT = '', MEASURE_PART = '', MEASURE_STOCK = '' } = process.env;
const FIREFOX = MEASURE_ENGINE === 'firefox';
const LANGUAGES = ['de-DE', 'de', 'en'];
/** Browsers take a name below `localhost` for a safe place, as they do https: they send `Sec-Fetch-*` there. */
const HOST = 'typed.localhost';
/** One that is none, for what browsers leave out for this machine's own names. */
const OTHER = 'typed.kage.test';
const HOUR = 3_600_000;

/** What of the engine's own the browser without a driver is started with. */
const kage = own as unknown as {
  readonly CHROME_SWITCHES?: readonly string[];
  readonly basePreferences?: (pdf: string) => Record<string, string | number | boolean>;
};

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Something that reached the proxy. */
interface Ask {
  readonly at: number;
  /** `open` is a connection by itself, `tunnel` a CONNECT, `direct` a request that was not sent as to a proxy. */
  readonly kind: 'open' | 'tunnel' | 'request' | 'direct';
  readonly ours: boolean;
  /** The connection it came on, by its port. */
  readonly on: number;
  readonly method?: string;
  readonly host?: string;
  readonly path?: string;
  readonly headers?: readonly (readonly [string, string])[];
}

/** What a document told of itself last; it holds everything it told before. */
interface Told {
  readonly id: string;
  readonly address: string;
  /** When the document began, on the clock of this file. */
  readonly origin: number;
  readonly states: Readonly<Record<string, unknown>>;
  readonly events: readonly (readonly unknown[])[];
}

const asks: Ask[] = [];
const told = new Map<string, Told>();

/** The page's own ear, from its first script on. */
const EAR = `
const id = Math.random().toString(36).slice(2), events = [], states = {};
const named = (target) => target === window ? 'window' : target === document ? 'document' : target?.id || target?.nodeName || 'nothing';
const now = () => Math.round(performance.now() * 10) / 10;
const state = () => ({
  at: now(), focused: document.hasFocus(), active: named(document.activeElement), visible: document.visibilityState,
  inner: innerWidth + 'x' + innerHeight, scrolled: scrollY > 0, field: document.getElementById('field')?.value ?? null,
  activation: navigator.userActivation ? [navigator.userActivation.hasBeenActive, navigator.userActivation.isActive] : null,
});
let due = 0;
const send = () => {
  clearTimeout(due);
  due = setTimeout(() => {
    const entry = performance.getEntriesByType('navigation')[0];
    states.end = state();
    navigator.sendBeacon('/report', JSON.stringify({
      id, address: location.href, origin: performance.timeOrigin, events,
      states: { ...states, referrer: document.referrer, history: history.length, type: entry?.type ?? null,
        activationStart: entry?.activationStart ?? null, prerendering: document.prerendering ?? null },
    }));
  }, 30);
};
const tell = (what, more = null) => {
  if (events.length < 300) events.push([now(), what, more, document.hasFocus()]);
  send();
};
states.first = state();
for (const type of ['keydown', 'keyup'])
  addEventListener(type, (event) => tell(type + ' ' + event.key, named(event.target)), true);
for (const type of ['focus', 'blur', 'input', 'pointerdown', 'pointermove', 'pointerover', 'wheel', 'mousemove'])
  addEventListener(type, (event) => tell(type, named(event.target)), true);
for (const type of ['pageshow', 'resize', 'scrollend']) addEventListener(type, () => tell(type));
document.addEventListener('visibilitychange', () => tell('visibilitychange', document.visibilityState));
addEventListener('DOMContentLoaded', () => { states.parsed = state(); send(); });
addEventListener('load', () => {
  states.load = state();
  send();
  setTimeout(() => { states.later = state(); send(); }, 1000);
});
let had = JSON.stringify([document.hasFocus(), innerWidth, innerHeight]);
setInterval(() => {
  const has = JSON.stringify([document.hasFocus(), innerWidth, innerHeight]);
  if (has !== had) { had = has; tell('state', has); }
}, 10);
`;

const pageOf = (autofocus: boolean) => `<!doctype html>
<html lang="de"><head><meta charset="utf-8"><title>Seite</title><script>${EAR}</script></head>
<body style="height: 5000px"><h1>Seite</h1><p><a id="link" href="/start">Start</a></p>
<p><input id="field"${autofocus ? ' autofocus' : ''}></p></body></html>`;

let site: http.Server;
const sockets = new Set<Socket>();

/** Answers for the test's hosts by the first part of the path, and refuses every other host. */
function answer(request: http.IncomingMessage, response: http.ServerResponse): void {
  const at = Date.now();
  const raw = request.url ?? '';
  const direct = raw.startsWith('/');
  const url = new URL(raw, 'http://direct.invalid');
  const ours = !direct && (url.hostname.endsWith('.localhost') || url.hostname === OTHER);
  const target = direct ? raw : raw.replace(/^[a-z]+:\/\/[^/?#]*/i, '');
  const headers: [string, string][] = [];
  for (let index = 0; index < request.rawHeaders.length; index += 2) {
    headers.push([request.rawHeaders[index] ?? '', request.rawHeaders[index + 1] ?? '']);
  }
  const report = ours && target === '/report';
  if (!report) {
    asks.push({
      at,
      kind: direct ? 'direct' : 'request',
      ours,
      on: request.socket.remotePort ?? 0,
      method: request.method ?? '',
      host: url.host,
      path: target,
      headers,
    });
  }
  const chunks: Buffer[] = [];
  request.on('error', () => undefined);
  request.on('data', (chunk: Buffer) => chunks.push(chunk));
  request.on('end', () => {
    if (report) {
      const one = JSON.parse(Buffer.concat(chunks).toString('utf8')) as Told;
      if (one.events.length >= (told.get(one.id)?.events.length ?? 0)) {
        told.set(one.id, one);
      }
      response.writeHead(204).end();
      return;
    }
    if (!ours) {
      response.writeHead(403).end();
      return;
    }
    const [, kind = '', rest = ''] = url.pathname.split('/');
    const page = (autofocus = false) => {
      response.writeHead(200, {
        'content-type': 'text/html; charset=utf-8',
        'cache-control': 'no-store',
      });
      response.end(pageOf(autofocus));
    };
    const slow = /^slow(\d+)$/.exec(kind)?.[1];
    if (url.pathname === '/favicon.ico') {
      response.writeHead(404).end();
    } else if (slow !== undefined) {
      setTimeout(page, Number(slow));
    } else if (kind === 'moved') {
      response.writeHead(302, { location: `/plain/${rest}` }).end();
    } else if (kind === 'empty') {
      response.writeHead(204).end();
    } else if (kind === 'file') {
      response.writeHead(200, {
        'content-type': 'application/octet-stream',
        'content-disposition': 'attachment; filename="datei.bin"',
      });
      response.end('datei');
    } else if (kind === 'broken') {
      request.socket.destroy();
    } else {
      page(kind === 'auto');
    }
  });
}

let engine: Engine;
let root = '';
let persona: FingerprintDocument;
let proxyPort = 0;
const displays = new DisplayPool();

beforeAll(async () => {
  site = http.createServer(answer);
  site.on('connection', (socket) => {
    asks.push({ at: Date.now(), kind: 'open', ours: false, on: socket.remotePort ?? 0 });
    sockets.add(socket);
    socket.on('error', () => undefined);
    socket.once('close', () => sockets.delete(socket));
  });
  site.on('connect', (request: http.IncomingMessage, socket: Socket) => {
    socket.on('error', () => undefined);
    asks.push({
      at: Date.now(),
      kind: 'tunnel',
      ours: false,
      on: socket.remotePort ?? 0,
      host: request.url ?? '',
    });
    socket.end('HTTP/1.1 403 Forbidden\r\n\r\n');
  });
  await new Promise<void>((resolve) => {
    site.listen(0, '127.0.0.1', resolve);
  });
  proxyPort = (site.address() as AddressInfo).port;
  root = await mkdtemp(path.join(tmpdir(), 'kage-measure-'));
  engine = await own.createEngine({
    personasDir: path.join(root, 'personas'),
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
  });
  persona = (
    await engine.generatePersona({
      seed: 'ab'.repeat(32),
      claimed_os: FIREFOX ? 'windows' : 'linux',
      languages: LANGUAGES,
      generator: FIREFOX ? 'camoufox-js' : null,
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

type Way = 'S' | 'B' | 'K' | 'H';

/** A browser of one of the four ways, and its display's keys. */
interface Open {
  readonly way: Way;
  readonly input: X11Input;
  /** What the driver told of it, where there is one. */
  readonly driver: (readonly [number, string])[];
  /** Kage's own way to an address (K). */
  go(address: string): Promise<readonly string[]>;
  close(): Promise<void>;
}

/** Starts a browser that nothing drives, as its own process group. */
async function start(way: 'S' | 'B', folder: string, display: string): Promise<() => Promise<void>> {
  const profile = path.join(folder, 'profile');
  await mkdir(profile, { recursive: true });
  const { width, height } = persona.native.screen;
  let command = '/opt/google/chrome/chrome';
  let args = [
    ...new Set([
      `--user-data-dir=${profile}`,
      '--no-first-run',
      '--no-default-browser-check',
      '--password-store=basic',
      // A dialog that would take the keys; no page sees it.
      '--disable-search-engine-choice-screen',
      ...(way === 'B'
        ? [
            ...(kage.CHROME_SWITCHES ?? []),
            '--use-gl=angle',
            '--use-angle=gl',
            '--ignore-gpu-blocklist',
          ]
        : []),
      '--window-position=0,32',
      `--window-size=${String(width)},${String(height - 32)}`,
      '--lang=de-DE',
      `--proxy-server=http://127.0.0.1:${String(proxyPort)}`,
      '--proxy-bypass-list=<-loopback>',
    ]),
  ];
  if (FIREFOX) {
    command = way === 'S' ? MEASURE_STOCK : '/opt/camoufox/camoufox-bin';
    args = ['--no-remote', '--profile', profile];
    args.push('--width', String(width), '--height', String(height));
    const preferences = {
      // Windows and dialogs of a first start, which would take the keys.
      'browser.aboutwelcome.enabled': false,
      'browser.preonboarding.enabled': false,
      'browser.shell.checkDefaultBrowser': false,
      'browser.startup.homepage_override.mstone': 'ignore',
      'datareporting.policy.dataSubmissionPolicyBypassNotification': true,
      'termsofuse.bypassNotification': true,
      'intl.accept_languages': LANGUAGES.join(', '),
      ...(way === 'B' ? (kage.basePreferences?.(path.join(folder, 'print.pdf')) ?? {}) : {}),
      'network.proxy.type': 1,
      'network.proxy.http': '127.0.0.1',
      'network.proxy.http_port': proxyPort,
      'network.proxy.ssl': '127.0.0.1',
      'network.proxy.ssl_port': proxyPort,
      'network.proxy.no_proxies_on': '',
      'network.proxy.allow_hijacking_localhost': true,
    };
    await writeFile(
      path.join(profile, 'user.js'),
      Object.entries(preferences)
        .map(([name, value]) => `user_pref(${JSON.stringify(name)}, ${JSON.stringify(value)});\n`)
        .join(''),
    );
  }
  const child = spawn(command, args, {
    env: {
      PATH: process.env['PATH'] ?? '/usr/bin:/bin',
      HOME: folder,
      DISPLAY: display,
      LANG: 'de_DE.UTF-8',
      LANGUAGE: 'de_DE',
      TZ: 'Europe/Berlin',
      MOZ_CRASHREPORTER_DISABLE: '1',
    },
    stdio: 'ignore',
    detached: true,
  });
  const ended = new Promise<void>((resolve) => {
    child.once('exit', () => {
      resolve();
    });
    child.once('error', () => {
      resolve();
    });
  });
  return async () => {
    if (child.pid !== undefined && child.exitCode === null && child.signalCode === null) {
      process.kill(-child.pid, 'SIGKILL');
    }
    await ended;
  };
}

let opened = 0;

async function openAlone(way: 'S' | 'B'): Promise<Open> {
  opened += 1;
  const { width, height } = persona.native.screen;
  const { number, display } = await displays.start(
    { width, height, depth: 24 },
    { layout: keyboardLayoutOf('de-DE', FIREFOX ? 'windows' : 'linux') },
  );
  let stop: (() => Promise<void>) | null = null;
  const close = async () => {
    await stop?.();
    await display.stop();
    displays.release(number);
  };
  try {
    stop = await start(way, path.join(root, `alone${String(opened)}`), display.name);
    // No window manager gives a window the focus here, as on Kage's displays.
    if ((await focusTopWindow(display.name, 40_000)) === null) {
      throw new Error('the browser showed no window in 40 s');
    }
    await sleep(5000);
    await focusTopWindow(display.name, 5000);
    const input = await X11Input.open(display.name);
    return {
      way,
      input,
      driver: [],
      go: () => Promise.reject(new Error('nobody drives this browser')),
      close: async () => {
        await input.close();
        await close();
      },
    };
  } catch (error) {
    await close();
    throw error;
  }
}

/** The events of the driver this file listens to, as far as it uses them. */
interface Emitter {
  on(event: string, listener: (what: Emitted) => void): unknown;
}
interface Emitted {
  url?(): string;
  isNavigationRequest?(): boolean;
  request?(): Emitted;
  parentFrame?(): unknown;
  status?(): number;
}

async function openKage(way: 'K' | 'H'): Promise<Open> {
  opened += 1;
  const context: EngineContext = await engine.openContext({
    persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
    fingerprint: persona,
    proxy: { server: `http://127.0.0.1:${String(proxyPort)}`, username: 'user', password: 'pass' },
    locale: 'de-DE',
    languages: LANGUAGES,
    timezone: 'Europe/Berlin',
    geolocation: null,
    screen: persona.native.screen,
    profile_dir: `personas/p${String(opened)}`,
  });
  const inside = context as unknown as {
    readonly parts: { readonly display: string; readonly context: Emitter };
    /** Chrome's open tab. */
    readonly tab?: { readonly page: Emitter };
    /** Firefox's. */
    readonly current?: Emitter;
  };
  const driver: [number, string][] = [];
  const listen = (page: Emitter, which: string) => {
    const note = (what: string) => driver.push([Date.now(), `${which}${what}`]);
    page.on('request', (request) => {
      if (request.isNavigationRequest?.() === true) note(`request ${request.url?.() ?? ''}`);
    });
    page.on('response', (response) => {
      if (response.request?.().isNavigationRequest?.() === true) {
        note(`response ${String(response.status?.())} ${response.url?.() ?? ''}`);
      }
    });
    page.on('requestfailed', (request) => {
      if (request.isNavigationRequest?.() === true) note(`failed ${request.url?.() ?? ''}`);
    });
    page.on('framenavigated', (frame) => {
      if (frame.parentFrame?.() === null) note(`navigated ${frame.url?.() ?? ''}`);
    });
    page.on('download', (download) => note(`download ${download.url?.() ?? ''}`));
    page.on('domcontentloaded', () => note('parsed'));
    page.on('load', () => note('load'));
  };
  if (way === 'H') {
    const page = inside.tab?.page ?? inside.current;
    if (page !== undefined) {
      listen(page, '');
    }
    inside.parts.context.on('page', (another) => {
      driver.push([Date.now(), 'another tab']);
      listen(another as unknown as Emitter, 'another tab: ');
    });
  }
  try {
    const input = await X11Input.open(inside.parts.display);
    return {
      way,
      input,
      driver,
      go: async (address) => {
        const events: FlowEvent[] = [];
        await context.flow(
          {
            behavior: { seed: '1'.repeat(64), typos: false },
            actions: [{ action: 'goto', url: address }],
            capture: {
              dom: false,
              raw: false,
              xhr: null,
              console: false,
              screenshot: null,
              pdf: null,
            },
            timeout_ms: 60_000,
          },
          {
            artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
            defaultArtifactPrefix: 'measure',
          },
          (event) => {
            events.push(event);
          },
        );
        return events.flatMap((event) =>
          event.type === 'step' && event.error !== null ? [event.error] : [],
        );
      },
      close: async () => {
        await input.close();
        await context.close();
      },
    };
  } catch (error) {
    await context.close();
    throw error;
  }
}

const open = (way: Way): Promise<Open> =>
  way === 'S' || way === 'B' ? openAlone(way) : openKage(way);

/** Presses one key, with the keys held that its character or the chord needs. */
async function press(input: X11Input, key: string, hold = 50, held: string[] = []): Promise<void> {
  const levels = input.levelsOf(key);
  const modifiers = [...held];
  if (levels.shift) modifiers.push('Shift');
  if (levels.altGr) modifiers.push('AltGraph');
  for (const modifier of modifiers) {
    await input.keyDown(modifier);
    await sleep(20);
  }
  await input.keyDown(key);
  await input.flush();
  await sleep(hold);
  await input.keyUp(key);
  for (const modifier of modifiers.reverse()) {
    await input.keyUp(modifier);
  }
  await input.flush();
}

/** One address, and how it is entered. */
interface Case {
  readonly name: string;
  readonly address: string;
  /** In a new tab, instead of the open one. */
  readonly tab?: boolean;
  /** How long Enter is held. */
  readonly hold?: number;
  /** Whether `Delete` takes away what the browser completed. */
  readonly cut?: boolean;
  /** What is pressed once the page is there, with no click before it. */
  readonly after?: readonly string[];
  /** Whether no page comes of it. */
  readonly none?: boolean;
  readonly gap?: number;
}

const KEYS = ['a', 'Tab', 'PageDown', 'F9'];

const write = (row: object) => {
  appendFileSync(MEASURE_OUT, `${JSON.stringify({ engine: MEASURE_ENGINE, ...row })}\n`);
};

/** Where the pointer rests: over the page. */
const REST = { x: 700, y: 640 };

/** Enters one address, and writes down what came of it. */
async function enter(browser: Open, one: Case, round: number): Promise<Told | null> {
  const { input, way } = browser;
  const began = Date.now();
  const seen = new Set(told.keys());
  const errors: string[] = [];
  let entered: number | null = null;
  let released: number | null = null;
  let pressed: number | null = null;
  let last: Told | null = null;
  try {
    await input.pointerMove(REST.x, REST.y);
    if (way === 'K') {
      errors.push(...(await browser.go(one.address)));
    } else {
      await press(input, one.tab === true ? 't' : 'l', 50, ['Control']);
      await sleep(one.tab === true ? 1200 : 300);
      const gap = one.gap ?? 70;
      for (const character of Array.from(one.address)) {
        await press(input, character, Math.min(gap, 50));
        await sleep(gap);
      }
      await sleep(200);
      if (one.cut === true) {
        await press(input, 'Delete');
        await sleep(150);
      }
      await input.keyDown('Enter');
      await input.flush();
      entered = Date.now();
      await sleep(one.hold ?? 80);
      await input.keyUp('Enter');
      await input.flush();
      released = Date.now();
    }
    const fresh = () => [...told.values()].filter((page) => !seen.has(page.id)).at(-1) ?? null;
    const until = Date.now() + (one.none === true ? 3000 : 15_000);
    while (Date.now() < until && fresh()?.states['later'] === undefined) {
      await sleep(100);
    }
    if (one.none !== true && fresh()?.states['later'] === undefined) {
      errors.push('no page told that it was there');
    }
    if (one.after !== undefined && fresh() !== null) {
      await sleep(1000);
      pressed = Date.now();
      for (const key of one.after) {
        await press(input, key);
        await sleep(500);
      }
      await sleep(600);
    }
    last = fresh();
  } catch (error) {
    errors.push(`not measured: ${String(error)}`);
  }
  write({
    way,
    case: one.name,
    round,
    address: one.address,
    began,
    entered,
    released,
    pressed,
    errors,
    asks: asks.filter((ask) => ask.at >= began),
    pages: [...told.values()].filter((page) => !seen.has(page.id)),
    driver: browser.driver.filter(([at]) => at >= began),
  });
  return last;
}

/** One browser, and the addresses entered in it, one after the other. */
async function session(way: Way, round: number, cases: readonly Case[]): Promise<void> {
  let browser: Open;
  try {
    browser = await open(way);
  } catch (error) {
    write({ way, case: 'start', round, errors: [`not measured: ${String(error)}`] });
    return;
  }
  try {
    for (const one of cases) {
      await enter(browser, one, round);
    }
  } finally {
    await browser.close().catch(() => undefined);
  }
}

/** What a browser asks for with nobody at its keys. */
async function idle(way: Way, round: number): Promise<void> {
  const began = Date.now();
  const errors: string[] = [];
  try {
    const browser = await open(way);
    await sleep(25_000);
    await browser.close();
  } catch (error) {
    errors.push(`not measured: ${String(error)}`);
  }
  const heard = asks.filter((ask) => ask.at >= began);
  write({ way, case: 'idle', round, began, errors, asks: heard, pages: [], driver: [] });
}

const at = (rest: string, host = HOST) => `http://${host}${rest}`;

/** The pages every way is asked for. */
const pages = (mark: string): Case[] => [
  { name: 'first', address: at(`/plain/${mark}`), after: KEYS },
  { name: 'later', address: at(`/plain/${mark}-2`), after: KEYS },
  { name: 'autofocus', address: at(`/auto/${mark}`), after: ['x', 'y'] },
];

/** What else an address may lead to. */
const outcomes = (mark: string): Case[] => [
  { name: 'again', address: at(`/plain/${mark}`) },
  { name: 'slow', address: at(`/slow1500/${mark}`), after: KEYS },
  { name: 'moved', address: at(`/moved/${mark}-3`) },
  { name: 'no content', address: at(`/empty/${mark}`), none: true },
  { name: 'file', address: at(`/file/${mark}`), none: true },
  { name: 'broken', address: at(`/broken/${mark}`), none: true },
  { name: 'after broken', address: at(`/plain/${mark}-4`) },
  // Kage's own session knows nothing of this one: it comes last.
  { name: 'new tab', address: at(`/plain/${mark}-5`), tab: true, after: KEYS },
];

/** Whether Enter goes to another page than the one typed, because the browser completes it. */
const completed: Case[] = [
  { name: 'longer', address: at('/shop/liste') },
  { name: 'longer', address: at('/shop/liste') },
  { name: 'shorter', address: at('/shop') },
  { name: 'shorter, cut', address: at('/shop/li'), cut: true },
  { name: 'shorter, bare', address: `${HOST}/sho` },
  { name: 'shorter, bare, cut', address: `${HOST}/sho`, cut: true },
];

const spelled = (round: number): Case[] => [
  { name: 'hash', address: at('/w/seite#teil') },
  { name: 'query', address: at('/w/suche?q=rote+schuhe&n=2') },
  { name: 'percent', address: at('/w/100%25') },
  { name: 'bare percent', address: at('/w/100%') },
  { name: '%20', address: at('/w/zwei%20worte') },
  { name: 'space', address: at('/w/zwei worte') },
  { name: 'umlaut', address: at('/w/grüße') },
  { name: 'port', address: at('/w/port', `${HOST}:8080`) },
  { name: 'umlaut host', address: at('/w/name', 'bücher.localhost') },
  { name: 'other host', address: at('/w/anders', OTHER) },
  { name: 'other host, again', address: at('/w/anders', OTHER) },
  { name: 'no scheme', address: `${HOST}/w/ohne` },
  { name: 'other host, no scheme', address: `${OTHER}/w/ohne` },
  ...(round === 1 ? [{ name: 'long', address: at(`/w/${'abcdefghi/'.repeat(200)}`), gap: 8 }] : []),
];

/** Enter held for that long, against a server that takes that long. */
const held: Case[] = [40, 150].flatMap((hold) =>
  [0, 300, 1500].map((slow) => ({
    name: `Enter ${String(hold)} ms, answer after ${String(slow)} ms`,
    address: at(`/slow${String(slow)}/h${String(hold)}`),
    hold,
  })),
);

it.runIf(MEASURE_PART === 'gate')(
  'types an address where the measurement says it does',
  async () => {
    const browser = await open('S');
    try {
      const [first] = pages('gate');
      if (first === undefined) throw new Error('no page');
      const page = await enter(browser, first, 0);
      const heard = (page?.events ?? []).flatMap(([, what]) =>
        typeof what === 'string' && what.startsWith('keydown ') ? [what.slice(8)] : [],
      );
      const got = asks.some((ask) => ask.ours && ask.path === '/plain/gate');
      // The address reached the bar and not the page; the letter after it reached the page.
      if (!got || page?.address !== first.address || heard[0] !== KEYS[0]) {
        throw new Error(`asked for it: ${String(got)}; the page heard ${JSON.stringify(heard)}`);
      }
    } finally {
      await browser.close();
    }
  },
  HOUR,
);

it.runIf(['S', 'B', 'K', 'H'].includes(MEASURE_PART))(
  `measures ${MEASURE_PART}`,
  async () => {
    const way = MEASURE_PART as Way;
    for (const round of [1, 2, 3]) {
      const mark = `${way.toLowerCase()}${String(round)}`;
      await session(way, round, [...pages(mark), ...(way === 'K' ? [] : outcomes(mark))]);
    }
    await idle(way, 1);
    await idle(way, 2);
    if (way === 'K') {
      return;
    }
    for (const round of [1, 2]) {
      await session(way, round, held);
      await session(way, round, completed);
      await session(way, round, spelled(round));
    }
  },
  HOUR,
);
