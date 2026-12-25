/**
 * What a page hears when `Tab` takes the focus out of it and the same key the
 * other way brings it back, on the fixture site's input recorder. Copied
 * beside an engine's sources by run.sh.
 *
 * - `alone`: the pinned browser as a person starts it, with no driver and no
 *   debugging port, its keys and its mouse pressed on its display.
 * - `attached`: Kage's browser with its driver, the same keys pressed the same way.
 * - `kage`: a flow of Kage's, whose hand goes back by itself.
 *
 * MEASURE_ENGINE, MEASURE_OUT the file, MEASURE_ROUNDS, MEASURE_LOAD what each
 * row is called, MEASURE_KINDS which of the three, with commas.
 */
import { spawn } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { FlowEvent, FlowRequest } from '@kage/contract';
import {
  ArtifactWriter,
  DisplayPool,
  X11Input,
  focusTopWindow,
  silentLog,
  type Engine,
  type EngineContext,
  type FingerprintDocument,
} from '@kage/engine-core';
import {
  removeTempFolder,
  startFixtureSite,
  startTestProxy,
  type FixtureSite,
  type TestProxy,
} from '@kage/engine-core/testing';
import { afterAll, beforeAll, it } from 'vitest';

import { createEngine } from './index.js';

const {
  MEASURE_ENGINE = '',
  MEASURE_OUT = '',
  MEASURE_ROUNDS = '1',
  MEASURE_LOAD = 'calm',
  MEASURE_KINDS = 'alone,attached,kage',
} = process.env;
const FIREFOX = MEASURE_ENGINE === 'firefox';
const ROUNDS = Array.from({ length: Number(MEASURE_ROUNDS) }, (_, at) => at + 1);
const KINDS = new Set(MEASURE_KINDS.split(','));
const LANGUAGES = ['de-DE', 'de', 'en'];
/** How long the focus is away before the hand is back: about as long as Kage takes to see it. */
const AWAY_MS = 700;

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** What the page told of itself last. */
interface Said {
  readonly told: readonly (readonly [number, string, boolean])[];
  readonly active: string;
  readonly focused: boolean;
  readonly field: string;
  readonly at: Readonly<Record<'field' | 'target', { readonly x: number; readonly y: number }>>;
}

let site: FixtureSite;
let proxy: TestProxy;
let engine: Engine;
let root = '';
let persona: FingerprintDocument;
const displays = new DisplayPool();

beforeAll(async () => {
  site = await startFixtureSite();
  proxy = await startTestProxy({ httpPort: site.port });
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
      claimed_os: FIREFOX ? 'windows' : 'linux',
      languages: LANGUAGES,
      generator: FIREFOX ? 'camoufox-js' : null,
      screen: { min_width: 1600, max_width: 1920, min_height: 900, max_height: 1080 },
    })
  ).fingerprint as FingerprintDocument;
}, 180_000);

afterAll(async () => {
  await engine.close();
  await proxy.stop();
  await site.stop();
  await removeTempFolder(root);
}, 120_000);

const write = (row: object) => {
  appendFileSync(
    MEASURE_OUT,
    `${JSON.stringify({ engine: MEASURE_ENGINE, load: MEASURE_LOAD, ...row })}\n`,
  );
};

/** What the page of a run told; every report holds the whole of it so far. */
async function said(run: string): Promise<Said | null> {
  let last: Said | null = null;
  for (const report of await site.reports()) {
    const one = report as unknown as Said;
    if (
      report['page'] === 'say' &&
      report['run'] === run &&
      one.told.length >= (last?.told.length ?? 0)
    ) {
      last = one;
    }
  }
  return last;
}

/** Waits until the page of a run told something `holds` is true of. */
async function until(run: string, what: string, holds: (now: Said) => boolean): Promise<Said> {
  const end = Date.now() + 40_000;
  for (;;) {
    const now = await said(run);
    if (now !== null && holds(now)) {
      return now;
    }
    if (Date.now() >= end) {
      throw new Error(`${what}: not in 40 s; the page says ${JSON.stringify(now)}`);
    }
    await sleep(100);
  }
}

async function press(input: X11Input, key: string, shift: boolean): Promise<void> {
  if (shift) {
    await input.keyDown('Shift');
    await sleep(60);
  }
  await input.keyDown(key);
  await sleep(80);
  await input.keyUp(key);
  if (shift) {
    await sleep(30);
    await input.keyUp('Shift');
  }
  await input.flush();
}

/** Where a `Tab` leaves the page from: its last field, or its first. */
type Edge = 'last' | 'first';

/** Out of the page from the field that has the focus. */
async function out(input: X11Input, edge: Edge): Promise<void> {
  if (edge === 'last') {
    // From the text field to the list, the last thing that takes the focus.
    await press(input, 'Tab', false);
    await sleep(400);
  }
  await press(input, 'Tab', edge === 'first');
  await sleep(AWAY_MS);
}

/** Back into it, and one field further the same way: whether the keys reach the page again. */
async function back(input: X11Input, edge: Edge): Promise<void> {
  for (let nth = 0; nth < 2; nth += 1) {
    await press(input, 'Tab', edge === 'last');
    await sleep(AWAY_MS);
  }
}

/** Starts the pinned browser on an address, as its own process group. */
async function startAlone(url: string, display: string, folder: string) {
  const profile = path.join(folder, 'profile');
  await mkdir(profile, { recursive: true });
  let command = '/opt/google/chrome/chrome';
  let args = [
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--password-store=basic',
    '--window-position=0,0',
    '--window-size=1920,1080',
    // Nothing but this machine's own site is reached.
    '--proxy-server=http://127.0.0.1:9',
    url,
  ];
  if (FIREFOX) {
    command = '/opt/camoufox/camoufox-bin';
    args = ['--no-remote', '--profile', profile, url];
    const preferences = {
      'network.proxy.type': 1,
      'network.proxy.http': '127.0.0.1',
      'network.proxy.http_port': 9,
      'network.proxy.ssl': '127.0.0.1',
      'network.proxy.ssl_port': 9,
      'network.proxy.no_proxies_on': '127.0.0.1',
      // The focus is the window's own, as on a desktop: this build says otherwise.
      'focusmanager.testmode': false,
    };
    await writeFile(
      path.join(profile, 'user.js'),
      Object.entries(preferences)
        .map(([name, value]) => `user_pref(${JSON.stringify(name)}, ${JSON.stringify(value)});\n`)
        .join(''),
    );
  }
  const child = spawn(command, args, {
    env: { PATH: process.env['PATH'] ?? '/usr/bin:/bin', HOME: folder, DISPLAY: display },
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

async function alone(run: string, edge: Edge): Promise<void> {
  const { number, display } = await displays.start({ width: 1920, height: 1080, depth: 24 });
  let stop: (() => Promise<void>) | null = null;
  let input: X11Input | null = null;
  try {
    const url = `http://127.0.0.1:${String(site.port)}/input/?say=${run}`;
    stop = await startAlone(url, display.name, path.join(root, run));
    await until(run, 'the page is there', () => true);
    await sleep(2000);
    // No window manager gives a window the focus here, as on Kage's displays.
    await focusTopWindow(display.name, 5000);
    await sleep(500);
    input = await X11Input.open(display.name);
    const start = edge === 'last' ? 'field' : 'target';
    const { at } = await until(run, 'where the field is', () => true);
    await input.pointerMove(at[start].x - 30, at[start].y - 12);
    await sleep(80);
    await input.pointerMove(at[start].x, at[start].y);
    await sleep(120);
    await input.buttonDown('left');
    await sleep(80);
    await input.buttonUp('left');
    await input.flush();
    await until(run, 'the field has the focus', (now) => now.active === start && now.focused);
    await sleep(600);
    await out(input, edge);
    await back(input, edge);
  } finally {
    await input?.close();
    await stop?.();
    await display.stop();
    displays.release(number);
  }
}

let opened = 0;
async function withContext(work: (context: EngineContext) => Promise<void>): Promise<void> {
  opened += 1;
  const context = await engine.openContext({
    persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
    fingerprint: persona,
    proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
    locale: 'de-DE',
    languages: LANGUAGES,
    timezone: 'Europe/Berlin',
    geolocation: null,
    screen: persona.native.screen,
    profile_dir: `personas/p${String(opened)}`,
  });
  try {
    await work(context);
  } finally {
    await context.close();
  }
}

type Action = FlowRequest['actions'][number];
const click = (selector: string): Action => ({ action: 'click', selector });
const tab = (key: string, human: boolean): Action => ({ action: 'press', key, human });

/** Runs a flow on the recorder, and gives what its steps failed with. */
async function flowOf(context: EngineContext, run: string, round: number, actions: Action[]) {
  const events: FlowEvent[] = [];
  await context.flow(
    {
      behavior: { seed: String(round % 10).repeat(64), typos: false },
      actions: [
        { action: 'goto', url: `http://fixture.kage.test/input/?say=${run}` },
        { action: 'wait_for', selector: 'body[data-ready]' },
        ...actions,
      ],
      capture: { dom: false, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
      timeout_ms: 120_000,
    },
    {
      artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
      defaultArtifactPrefix: 'measure',
    },
    (event) => {
      events.push(event);
    },
  );
  await sleep(800);
  return events.flatMap((event) =>
    event.type === 'step' && event.error !== null ? [event.error] : [],
  );
}

/** One run: what the page told of it, or what went wrong, is a row either way. */
async function measure(
  kind: string,
  what: string,
  round: number,
  work: (run: string) => Promise<readonly string[]>,
): Promise<void> {
  const run = [kind, what, MEASURE_LOAD, round].join('.');
  let errors: readonly string[];
  try {
    errors = await work(run);
  } catch (error) {
    errors = [`not measured: ${String(error)}`];
  }
  await sleep(200);
  const last = await said(run);
  write({
    kind,
    what,
    round,
    errors,
    told: last?.told ?? [],
    active: last?.active ?? null,
    focused: last?.focused ?? null,
    field: last?.field ?? null,
  });
  await site.reset();
}

const HOUR = 3_600_000;

it.runIf(KINDS.has('alone'))(
  'says what the page hears with nobody driving the browser',
  async () => {
    for (const round of ROUNDS) {
      for (const edge of ['last', 'first'] as const) {
        await measure('alone', edge, round, async (run) => {
          await alone(run, edge);
          return [];
        });
      }
    }
  },
  HOUR,
);

it.runIf(KINDS.has('attached'))(
  'says what the page hears with the driver there and the same keys',
  async () => {
    for (const round of ROUNDS) {
      for (const edge of ['last', 'first', 'left'] as const) {
        await measure('attached', edge, round, async (run) => {
          const errors: string[] = [];
          await withContext(async (context) => {
            const { display } = (
              context as unknown as { readonly parts: { readonly display: string } }
            ).parts;
            const start = edge === 'first' ? '#target' : '#field';
            errors.push(...(await flowOf(context, run, round, [click(start)])));
            const input = await X11Input.open(display);
            try {
              await out(input, edge === 'first' ? 'first' : 'last');
              if (edge !== 'left') {
                await back(input, edge);
              }
            } finally {
              await input.close();
            }
            if (edge === 'left') {
              // Nobody goes back: whether the next request's tab has the keys.
              const next = `${run}.next`;
              const type: Action = { action: 'type', selector: '#field', text: 'ok' };
              errors.push(...(await flowOf(context, next, round, [type])));
              const after = await said(next);
              write({
                kind: 'attached',
                what: 'next',
                round,
                errors: [],
                told: after?.told ?? [],
                active: after?.active ?? null,
                focused: after?.focused ?? null,
                field: after?.field ?? null,
              });
            }
          });
          return errors;
        });
      }
    }
  },
  HOUR,
);

it.runIf(KINDS.has('kage'))(
  'says what the page hears of a flow',
  async () => {
    const flows: Readonly<Record<string, Action[]>> = {
      press: [click('#field'), tab('Tab', true), tab('Tab', true)],
      text: [{ action: 'type', selector: '#field', text: 'a\t\tfix\n' }],
      driver: [click('#field'), tab('Tab', false), tab('Tab', false)],
      'driver-first': [click('#target'), tab('Shift+Tab', false)],
    };
    for (const round of ROUNDS) {
      await withContext(async (context) => {
        for (const [what, actions] of Object.entries(flows)) {
          await measure('kage', what, round, (run) => flowOf(context, run, round, actions));
        }
      });
    }
  },
  HOUR,
);
