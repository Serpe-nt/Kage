/**
 * What a page reads of its window at its first script (F505), and what comes
 * of the windows it opens and moves (F506). Copied beside an engine's sources
 * by run.sh, which names the way:
 *
 * - `person-*`: the stock browser as a person starts it, on a display with an
 *   ordinary window manager and a panel (`mutter`, `xfwm4`), or in a Wayland
 *   session of GNOME's (`wayland`).
 * - `bare`: the stock browser on a display with nothing but the X server.
 * - `desktop`: the stock browser on Kage's display. `switches` adds Kage's two
 *   switches for the window, `build` all of Kage's switches and settings, and
 *   `placed` is `build` with the window's place in the profile, not in switches.
 * - `kage`: Kage as it is. `kage-placed`: with the window's place in the profile.
 *
 * Nobody drives a browser that is not Kage's: the page does it all, and popups
 * are let through; in Kage a hand's click comes before each. The proxy is this
 * file: it answers for the test's hosts itself and refuses every other.
 */
import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { chmod, mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import http from 'node:http';
import type { AddressInfo, Socket } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';

import type { FlowAction, FlowEvent } from '@kage/contract';
import {
  ArtifactWriter,
  DisplayPool,
  X11Connection,
  X11Input,
  focusTopWindow,
  keyboardLayoutOf,
  silentLog,
  type Engine,
  type EngineContext,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder } from '@kage/engine-core/testing';
import { afterAll, beforeAll, it, vi } from 'vitest';

import * as own from './index.js';

const {
  MEASURE_ENGINE = '',
  MEASURE_OUT = '',
  MEASURE_STOCK = '',
  MEASURE_TOOLS = '',
  MEASURE_WAY = '',
} = process.env;
const FIREFOX = MEASURE_ENGINE === 'firefox';
const LANGUAGES = ['de-DE', 'de', 'en'];
const HOST = 'windows.localhost';
/** Another site. */
const OTHER = 'windows.kage.test';
const PANEL = 32;
const HOUR = 3_600_000;

const run = promisify(execFile);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** The place of the window as a Chrome keeps it in its profile. */
const placeOf = (width: number, height: number) => ({
  browser: {
    window_placement: {
      left: 0,
      top: PANEL,
      right: width,
      bottom: height,
      maximized: false,
      work_area_left: 0,
      work_area_top: PANEL,
      work_area_right: width,
      work_area_bottom: height,
    },
  },
});

// `kage-placed`: the launch plan with the window's place in the profile's preferences.
vi.mock('./launch-plan.js', async (original) => {
  const real = await original<Record<string, unknown>>();
  type Plan = {
    readonly args: readonly string[];
    readonly preferences: object;
    readonly display: { readonly width: number; readonly height: number };
  };
  const launchPlan = (...given: unknown[]): Plan => {
    const plan = (real['launchPlan'] as (...all: unknown[]) => Plan)(...given);
    const ofWindow = (argument: string) => /^--window-(position|size)=/.test(argument);
    const started: Plan =
      MEASURE_WAY === 'kage-placed'
        ? {
            ...plan,
            args: plan.args.filter((argument) => !ofWindow(argument)),
            preferences: { ...plan.preferences, ...placeOf(plan.display.width, plan.display.height) },
          }
        : plan;
    if (!FIREFOX) {
      // What Kage's browser is started with is in the rows, not only meant.
      write({
        row: 'plan',
        window: started.args.filter(ofWindow),
        preferences: 'browser' in started.preferences ? started.preferences.browser : null,
      });
    }
    return started;
  };
  return { ...real, launchPlan };
});

/** What of the engine's own a browser without a driver is started with. */
const kage = own as unknown as {
  readonly CHROME_SWITCHES?: readonly string[];
  readonly basePreferences?: (pdf: string) => Record<string, string | number | boolean>;
};

const write = (row: object) => {
  appendFileSync(MEASURE_OUT, `${JSON.stringify({ engine: MEASURE_ENGINE, way: MEASURE_WAY, ...row })}\n`);
};

let site: http.Server;
let engine: Engine;
let root = '';
let persona: FingerprintDocument;
let port = 0;
let started = 0;
const displays = new DisplayPool();
const sockets = new Set<Socket>();

/** The display whose windows are looked at now; `null` where it is no X server's. */
let truth: X11Connection | null = null;
/** Where the page that asks goes on to. */
let queue: string[] = [];
let ended = false;
/** What pages told of themselves, by the kind their address names. */
const heard = new Map<string, number>();

/** The windows of the display but menus and tooltips, bottom first, as the X server knows them. */
async function windowsShown(): Promise<string[]> {
  if (truth === null) {
    return [];
  }
  const shown: string[] = [];
  for (const window of await truth.queryTree(truth.setup.root)) {
    const state = await truth.windowState(window).catch(() => null);
    if (state?.viewable === true && !state.overrideRedirect) {
      shown.push(
        `${String(state.width)}x${String(state.height)}@${String(state.x)},${String(state.y)}`,
      );
    }
  }
  return shown;
}

const PAGE = () => `<!doctype html>
<html lang="de"><head><meta charset="utf-8"><title>Seite</title><script type="text/javascript">
(() => {
${readFileSync(path.join(MEASURE_TOOLS, 'page.js'), 'utf8')}
})();
</script></head>
<body style="height: 3000px"><h1>Seite</h1><p><button id="go">Weiter</button></p></body></html>`;

/** Answers for the test's hosts, and refuses every other. */
function answer(request: http.IncomingMessage, response: http.ServerResponse): void {
  const raw = request.url ?? '';
  const url = new URL(raw, 'http://direct.invalid');
  const ours = !raw.startsWith('/') && [HOST, OTHER].includes(url.hostname);
  const chunks: Buffer[] = [];
  request.on('error', () => undefined);
  request.on('data', (chunk: Buffer) => chunks.push(chunk));
  request.on('end', () => {
    if (!ours) {
      response.writeHead(403).end();
      return;
    }
    if (request.method === 'POST') {
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8')) as Record<string, unknown>;
      const say = (what: object) => {
        response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(what));
      };
      if (url.pathname === '/next') {
        const to = queue.shift() ?? null;
        ended = to === null;
        say({ to });
      } else if (url.pathname === '/display') {
        windowsShown().then(
          (windows) => {
            say({ windows });
          },
          () => {
            say({ windows: ['not read'] });
          },
        );
      } else {
        if (url.pathname === '/report') {
          const kind = new URLSearchParams(String(body['search'])).get('kind') ?? '';
          heard.set(kind, (heard.get(kind) ?? 0) + 1);
        }
        write({ row: url.pathname.slice(1), ...body });
        say({});
      }
      return;
    }
    if (url.pathname === '/favicon.ico') {
      response.writeHead(404).end();
      return;
    }
    setTimeout(
      () => {
        response.writeHead(200, {
          'content-type': 'text/html; charset=utf-8',
          'cache-control': 'no-store',
        });
        response.end(PAGE());
      },
      Number(url.searchParams.get('slow') ?? 0),
    );
  });
}

beforeAll(async () => {
  site = http.createServer(answer);
  site.on('connection', (socket) => {
    sockets.add(socket);
    socket.on('error', () => undefined);
    socket.once('close', () => sockets.delete(socket));
  });
  site.on('connect', (_request: http.IncomingMessage, socket: Socket) => {
    socket.on('error', () => undefined);
    socket.end('HTTP/1.1 403 Forbidden\r\n\r\n');
  });
  await new Promise<void>((resolve) => {
    site.listen(0, '127.0.0.1', resolve);
  });
  port = (site.address() as AddressInfo).port;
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

/** Waits for something, and says whether it came. */
async function until(what: () => boolean | Promise<boolean>, withinMs: number): Promise<boolean> {
  for (const end = Date.now() + withinMs; Date.now() < end; await sleep(100)) {
    if (await what()) {
      return true;
    }
  }
  return false;
}

/** Starts a program as its own process group. */
function begin(command: string, args: readonly string[], env: NodeJS.ProcessEnv) {
  const said: string[] = [];
  const child: ChildProcess = spawn(command, args, {
    env: { PATH: process.env['PATH'] ?? '/usr/bin:/bin', ...env },
    stdio: ['ignore', 'pipe', 'pipe'],
    detached: true,
  });
  for (const stream of [child.stdout, child.stderr]) {
    stream?.on('data', (chunk: Buffer) => {
      said.push(chunk.toString('utf8'));
      said.splice(0, said.length - 40);
    });
  }
  const over = new Promise<void>((resolve) => {
    child.once('exit', () => {
      resolve();
    });
    child.once('error', (error) => {
      said.push(String(error));
      resolve();
    });
  });
  return {
    said: () => said.join('').slice(-1500),
    stop: async () => {
      if (child.pid !== undefined && child.exitCode === null && child.signalCode === null) {
        try {
          process.kill(-child.pid, 'SIGKILL');
        } catch {
          // It ended meanwhile.
        }
      }
      await over;
    },
  };
}

/** Where a browser shows its windows. */
interface Desktop {
  /** The X display; `null` in a Wayland session. */
  readonly display: string | null;
  /** Whether nobody else gives a window the keyboard. */
  readonly unmanaged: boolean;
  readonly env: NodeJS.ProcessEnv;
  close(): Promise<void>;
}

/** Kage's display, as its engine starts it. */
async function kagesDesktop(): Promise<Desktop> {
  const { width, height } = persona.native.screen;
  const { number, display } = await displays.start(
    { width, height, depth: 24 },
    {
      layout: keyboardLayoutOf('de-DE', FIREFOX ? 'windows' : 'linux'),
      ...(FIREFOX ? {} : { workArea: { x: 0, y: PANEL, width, height: height - PANEL } }),
    },
  );
  return {
    display: display.name,
    unmanaged: true,
    env: { DISPLAY: display.name },
    close: async () => {
      await display.stop();
      displays.release(number);
    },
  };
}

/** An X server, or a Wayland session, with what `manager` names for its windows. */
async function otherDesktop(manager: 'bare' | 'mutter' | 'xfwm4' | 'wayland'): Promise<Desktop> {
  const { width, height } = persona.native.screen;
  started += 1;
  const home = path.join(root, `desktop${String(started)}`);
  const runtime = path.join(home, 'run');
  await mkdir(runtime, { recursive: true });
  await chmod(runtime, 0o700);
  const running: ReturnType<typeof begin>[] = [];
  const close = async () => {
    for (const one of running.reverse()) {
      await one.stop();
    }
  };
  const session = { HOME: home, XDG_RUNTIME_DIR: runtime, GSETTINGS_BACKEND: 'memory' };
  try {
    if (manager === 'wayland') {
      const mutter = begin(
        'dbus-run-session',
        [
          '--',
          'mutter',
          '--headless',
          '--wayland',
          '--no-x11',
          '--wayland-display=measure-0',
          `--virtual-monitor=${String(width)}x${String(height)}`,
        ],
        session,
      );
      running.push(mutter);
      if (!(await until(() => existsSync(path.join(runtime, 'measure-0')), 30_000))) {
        throw new Error(`no Wayland session: ${mutter.said()}`);
      }
      await sleep(2000);
      return {
        display: null,
        unmanaged: false,
        env: {
          XDG_RUNTIME_DIR: runtime,
          WAYLAND_DISPLAY: 'measure-0',
          XDG_SESSION_TYPE: 'wayland',
          XDG_CURRENT_DESKTOP: 'GNOME',
          MOZ_ENABLE_WAYLAND: '1',
        },
        close,
      };
    }
    const display = `:${String(60 + started)}`;
    const server = begin(
      'Xvfb',
      [display, '-screen', '0', `${String(width)}x${String(height)}x24`, '-nolisten', 'tcp', '-noreset'],
      {},
    );
    running.push(server);
    const env = { DISPLAY: display };
    const property = async (name: string) =>
      (await run('xprop', ['-display', display, '-root', name]).catch(() => null))?.stdout ?? '';
    if (!(await until(async () => (await property('_NET_WORKAREA')) !== '', 20_000))) {
      throw new Error(`no X server: ${server.said()}`);
    }
    await run('setxkbmap', ['-display', display, '-layout', keyboardLayoutOf('de-DE', 'linux')]);
    if (manager !== 'bare') {
      const windows = begin(
        'dbus-run-session',
        manager === 'mutter' ? ['--', 'mutter', '--x11'] : ['--', 'xfwm4', '--compositor=off'],
        { ...session, ...env, XDG_SESSION_TYPE: 'x11' },
      );
      running.push(windows);
      const managed = async () => (await property('_NET_SUPPORTING_WM_CHECK')).includes('window id');
      if (!(await until(managed, 30_000))) {
        throw new Error(`no window manager: ${windows.said()}`);
      }
      running.push(
        begin('/usr/bin/python3', [path.join(MEASURE_TOOLS, 'panel.py'), String(width), String(PANEL)], env),
      );
      const withPanel = async () =>
        (await property('_NET_WORKAREA')).includes(`0, ${String(PANEL)}, `);
      if (!(await until(withPanel, 10_000))) {
        throw new Error(`the panel takes no room: ${await property('_NET_WORKAREA')}`);
      }
    }
    write({ row: 'desktop', manager, area: (await property('_NET_WORKAREA')).trim() });
    return { display, unmanaged: manager === 'bare', env, close };
  } catch (error) {
    await close();
    throw error;
  }
}

const at = (rest: string, host = HOST) => `http://${host}${rest}`;

/** Starts a browser that nobody drives at an address. */
async function alone(desktop: Desktop, address: string) {
  started += 1;
  const folder = path.join(root, `alone${String(started)}`);
  const profile = path.join(folder, 'profile');
  await mkdir(path.join(profile, 'Default'), { recursive: true });
  const { width, height } = persona.native.screen;
  const way = MEASURE_WAY;
  if (FIREFOX) {
    const person = way.startsWith('person-');
    const preferences = {
      // Windows and dialogs of a first start.
      'browser.aboutwelcome.enabled': false,
      'browser.preonboarding.enabled': false,
      'browser.shell.checkDefaultBrowser': false,
      'browser.startup.homepage_override.mstone': 'ignore',
      'datareporting.policy.dataSubmissionPolicyBypassNotification': true,
      'termsofuse.bypassNotification': true,
      ...(person ? {} : (kage.basePreferences?.(path.join(folder, 'print.pdf')) ?? {})),
      'dom.disable_open_during_load': false,
      'network.proxy.type': 1,
      'network.proxy.http': '127.0.0.1',
      'network.proxy.http_port': port,
      'network.proxy.ssl': '127.0.0.1',
      'network.proxy.ssl_port': port,
      'network.proxy.no_proxies_on': '',
      'network.proxy.allow_hijacking_localhost': true,
    };
    await writeFile(
      path.join(profile, 'user.js'),
      Object.entries(preferences)
        .map(([name, value]) => `user_pref(${JSON.stringify(name)}, ${JSON.stringify(value)});\n`)
        .join(''),
    );
    return begin(
      person ? MEASURE_STOCK : '/opt/camoufox/camoufox-bin',
      ['--no-remote', '--profile', profile, address],
      { ...environment(folder), ...desktop.env, MOZ_CRASHREPORTER_DISABLE: '1' },
    );
  }
  if (way === 'placed') {
    await writeFile(
      path.join(profile, 'Default', 'Preferences'),
      JSON.stringify(placeOf(width, height)),
    );
  }
  const args = new Set([
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--password-store=basic',
    '--disable-search-engine-choice-screen',
    // The page opens its windows with nobody's click.
    '--disable-popup-blocking',
    '--lang=de-DE',
    `--proxy-server=http://127.0.0.1:${String(port)}`,
    ...(desktop.display === null ? ['--ozone-platform=wayland'] : []),
    '--proxy-bypass-list=<-loopback>',
    ...(way === 'build' || way === 'placed'
      ? [...(kage.CHROME_SWITCHES ?? []), '--use-gl=angle', '--use-angle=gl', '--ignore-gpu-blocklist']
      : []),
    ...(way === 'build' || way === 'switches'
      ? [`--window-position=0,${String(PANEL)}`, `--window-size=${String(width)},${String(height - PANEL)}`]
      : []),
    address,
  ]);
  return begin('/opt/google/chrome/chrome', [...args], { ...environment(folder), ...desktop.env });
}

const environment = (folder: string) => ({
  HOME: folder,
  LANG: 'de_DE.UTF-8',
  LANGUAGE: 'de_DE',
  TZ: 'Europe/Berlin',
});

/** Every other one of a row of pages comes 400 ms late. */
const slow = (index: number) => (index % 2 === 0 ? '' : '&slow=400');

/** The windows a page asks for, by name. */
const ASKED: readonly (readonly [string, string])[] = [
  ['a size', 'features=width=420,height=310'],
  ['a size and a place', 'features=width=420,height=310,left=200,top=150'],
  ['only a place', 'features=left=200,top=150'],
  ['neither', 'features=popup'],
  ['too large', 'features=width=4000,height=3000'],
  ['off the screen', 'features=width=420,height=310,left=5000,top=4000'],
  ['too small', 'features=width=20,height=20'],
  ['a tab', ''],
  ['its own window', 'self'],
];

const movesAt = (name: string, features: string, round: number, rest: string) =>
  at(
    `/moves?kind=opener&name=${encodeURIComponent(name)}&round=${String(round)}&${features
      .replaceAll(',', '%2C')
      .replace(/^features=(.*)$/, (_all, value: string) => `features=${value.replaceAll('=', '%3D')}`)}${rest}`,
  );

const SIZED = encodeURIComponent('width=420,height=310');

/** Presses one key, with the keys held that its character or the chord needs. */
async function press(input: X11Input, key: string, held: readonly string[] = []): Promise<void> {
  const levels = input.levelsOf(key);
  const modifiers = [
    ...held,
    ...(levels.shift ? ['Shift'] : []),
    ...(levels.altGr ? ['AltGraph'] : []),
  ];
  for (const modifier of modifiers) {
    await input.keyDown(modifier);
  }
  await input.keyDown(key);
  await input.flush();
  await sleep(20);
  await input.keyUp(key);
  for (const modifier of modifiers.reverse()) {
    await input.keyUp(modifier);
  }
  await input.flush();
  await sleep(15);
}

/** Addresses typed into the open tab and into new ones. */
async function typed(desktop: Desktop, display: string): Promise<void> {
  if (desktop.unmanaged) {
    await focusTopWindow(display, 5000);
  }
  const input = await X11Input.open(display);
  try {
    for (const [kind, chord] of [
      ['typed', 'l'],
      ['newtab', 't'],
    ] as const) {
      for (let index = 0; index < 16; index += 1) {
        const before = heard.get(kind) ?? 0;
        await press(input, chord, ['Control']);
        await sleep(chord === 't' ? 1000 : 250);
        for (const character of at(`/plain?kind=${kind}&n=${String(index)}${slow(index)}`)) {
          await press(input, character);
        }
        await sleep(150);
        await press(input, 'Delete');
        await press(input, 'Enter');
        if (!(await until(() => (heard.get(kind) ?? 0) > before, 8000))) {
          write({ row: 'lost', what: `${kind} ${String(index)} did not come` });
        }
      }
    }
  } finally {
    await input.close();
  }
}

/** Everything a browser does that nobody drives. */
async function measureAlone(desktop: Desktop): Promise<void> {
  // The last two go on: one through the pages, one through the moves, which change its window.
  const starts = 26;
  for (let index = 0; index < starts; index += 1) {
    const goes = index >= starts - 2;
    const last = index === starts - 1;
    const moved = [1, 2, 3].flatMap((round) =>
      ASKED.map(([name, features]) => movesAt(name, features, round, '&goes')),
    );
    queue = !goes
      ? []
      : last
        ? moved
        : [
          ...Array.from({ length: 30 }, (_, n) => at(`/plain?kind=same&goes&n=${String(n)}${slow(n)}`)),
          ...Array.from({ length: 30 }, (_, n) =>
            at(`/plain?kind=other&goes&n=${String(n)}${slow(n)}`, n % 2 === 0 ? OTHER : HOST),
          ),
          at(`/opens?kind=popup&goes&count=24&features=${SIZED}`),
          at('/opens?kind=tab&goes&count=24'),
        ];
    ended = false;
    const before = heard.get('first') ?? 0;
    const address = at(`/plain?kind=first&n=${String(index)}${slow(index)}${goes ? '&goes' : ''}`);
    const browser = await alone(desktop, address);
    try {
      if (!(await until(() => (heard.get('first') ?? 0) > before, 40_000))) {
        write({ row: 'lost', what: `start ${String(index)}: ${browser.said()}` });
        continue;
      }
      if (goes) {
        if (!(await until(() => ended, 900_000))) {
          write({ row: 'lost', what: `the row of pages ended early: ${String(queue.length)} left` });
        }
        if (!last && desktop.display !== null) {
          await typed(desktop, desktop.display);
        }
      }
    } finally {
      await browser.stop();
    }
  }
}

const NO_CAPTURE = {
  dom: false,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: null,
} as const;

/** The same in Kage: its own ways to a page, and its hand's click before a page opens a window. */
async function measureKage(): Promise<void> {
  const profile = { number: 0 };
  const withKage = async (work: (context: EngineContext) => Promise<void>) => {
    profile.number += 1;
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint: persona,
      proxy: { server: `http://127.0.0.1:${String(port)}`, username: 'user', password: 'pass' },
      locale: 'de-DE',
      languages: LANGUAGES,
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: persona.native.screen,
      profile_dir: `personas/p${String(profile.number)}`,
    });
    truth = await X11Connection.connect(
      (context as unknown as { parts: { display: string } }).parts.display,
    );
    try {
      await work(context);
    } finally {
      truth.close();
      truth = null;
      await context.close();
    }
  };
  const flow = async (context: EngineContext, actions: readonly FlowAction[]) => {
    const over = context.flow(
      {
        behavior: { seed: '1'.repeat(64), typos: false },
        actions: [...actions],
        capture: NO_CAPTURE,
        timeout_ms: 110_000,
      },
      {
        artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
        defaultArtifactPrefix: 'measure',
      },
      (event: FlowEvent) => {
        if (event.type === 'step' && event.error !== null) {
          write({ row: 'lost', what: `${event.action}: ${event.error}` });
        }
      },
    );
    await over.catch((error: unknown) => {
      write({ row: 'lost', what: `a flow: ${String(error)}` });
    });
  };
  const stay: FlowAction = { action: 'wait_for', ms: 1200 };
  const ready: FlowAction = { action: 'wait_for', selector: '[data-ready]', timeout_ms: 10_000 };
  const opened = (index: number): FlowAction[] => [
    { action: 'click', selector: '#go' },
    { action: 'wait_for', selector: `[data-done-${String(index)}]`, timeout_ms: 30_000 },
  ];
  for (let index = 0; index < 24; index += 1) {
    await withKage((context) =>
      flow(context, [
        { action: 'goto', url: at(`/plain?kind=first&n=${String(index)}${slow(index)}`) },
        stay,
      ]),
    );
  }
  await withKage(async (context) => {
    for (let index = 0; index < 30; index += 1) {
      await flow(context, [
        { action: 'goto', url: at(`/plain?kind=newtab&n=${String(index)}${slow(index)}`) },
        stay,
      ]);
    }
    for (let part = 0; part < 3; part += 1) {
      await flow(
        context,
        Array.from({ length: 10 }, (_, n): FlowAction[] => [
          // A flow's first address is one in a new tab.
          {
            action: 'goto',
            url: at(
              `/plain?kind=${n === 0 ? 'newtab' : 'typed'}&n=${String(part * 10 + n)}${slow(n)}`,
            ),
          },
          stay,
        ]).flat(),
      );
    }
    for (const kind of ['same', 'other']) {
      queue = Array.from({ length: 29 }, (_, n) =>
        at(
          `/plain?kind=${kind}&goes&n=${String(n + 1)}${slow(n + 1)}`,
          kind === 'other' && n % 2 === 0 ? OTHER : HOST,
        ),
      );
      await flow(context, [
        { action: 'goto', url: at(`/plain?kind=begin&goes`) },
        { action: 'wait_for', selector: '[data-end]', timeout_ms: 90_000 },
      ]);
    }
    for (const [kind, features] of [
      ['popup', SIZED],
      ['tab', ''],
    ] as const) {
      for (let part = 0; part < 4; part += 1) {
        await flow(context, [
          { action: 'goto', url: at(`/opens?kind=${kind}&click&count=6&features=${features}`) },
          ready,
          ...Array.from({ length: 6 }, (_, index) => opened(index)).flat(),
        ]);
      }
    }
    for (const round of [1, 2, 3]) {
      for (const [name, features] of ASKED) {
        await flow(context, [
          { action: 'goto', url: movesAt(name, features, round, '&click') },
          ready,
          ...opened(0),
        ]);
      }
    }
  });
}

it(
  `measures ${MEASURE_ENGINE} ${MEASURE_WAY}`,
  async () => {
    if (MEASURE_WAY.startsWith('kage')) {
      await measureKage();
      return;
    }
    const manager = /(bare|mutter|xfwm4|wayland)$/.exec(MEASURE_WAY)?.[1];
    const desktop = await (manager === undefined
      ? kagesDesktop()
      : otherDesktop(manager as 'bare' | 'mutter' | 'xfwm4' | 'wayland'));
    try {
      truth = desktop.display === null ? null : await X11Connection.connect(desktop.display);
      await measureAlone(desktop);
    } finally {
      truth?.close();
      truth = null;
      await desktop.close();
    }
  },
  HOUR,
);
