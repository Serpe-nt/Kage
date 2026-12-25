/**
 * Which of Kage's switches has a page's first script read a window of 0 by 0
 * more often (F505). Copied beside the Chromium engine's sources by
 * switches.sh. The stock Chrome runs on Kage's display and nobody drives it:
 * a page goes on to the next by itself, and every page is answered 400 ms
 * late. `all` has all of Kage's switches, `none` has none of them, and
 * `without-*` leaves one group out. The ways take turns, in another order each
 * round, so that a slow moment of the machine is no way's own.
 *
 * `all` and `none` open windows too: what their opener reads at once, and how
 * long `window.open` takes with no driver (F507).
 *
 * The proxy is this file: it answers for the test's two hosts itself and
 * refuses every other.
 */
import { spawn } from 'node:child_process';
import { appendFileSync, readFileSync } from 'node:fs';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import http from 'node:http';
import type { AddressInfo, Socket } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { DisplayPool, keyboardLayoutOf } from '@kage/engine-core';
import { removeTempFolder } from '@kage/engine-core/testing';
import { afterAll, beforeAll, it } from 'vitest';

import { CHROME_SWITCHES } from './launch-plan.js';

const { MEASURE_OUT = '', MEASURE_TOOLS = '' } = process.env;
const HOST = 'one.measure.test';
const OTHER = 'two.measure.test';
const [WIDTH, HEIGHT, PANEL] = [1920, 1080, 32];
const ROUNDS = 5;
/** Pages of each kind that a way has in a round. */
const PAGES = 20;
const WINDOWS = 6;

/** What every way has: without them a new profile shows windows or bars of its own. */
const ALWAYS = [
  '--no-first-run',
  '--no-default-browser-check',
  '--password-store=basic',
  '--disable-search-engine-choice-screen',
];
const GROUPS: Readonly<Record<string, readonly string[]>> = {
  gl: ['--use-gl=angle', '--use-angle=gl', '--ignore-gpu-blocklist'],
  features: [
    '--enable-features=CDPScreenshotNewSurface',
    '--disable-features=MediaRouter,DialMediaRouteProvider,OptimizationHints',
  ],
  page: ['--disable-blink-features=AutomationControlled', '--export-tagged-pdf'],
  'test-type': ['--test-type'],
  quiet: [
    '--disable-background-networking',
    '--disable-breakpad',
    '--disable-hang-monitor',
    '--disable-prompt-on-repost',
  ],
  shm: ['--disable-dev-shm-usage'],
};
const WAYS = ['none', 'all', ...Object.keys(GROUPS).map((group) => `without-${group}`)];
const switchesOf = (way: string) =>
  way === 'none'
    ? []
    : Object.entries(GROUPS).flatMap(([group, switches]) =>
        way === `without-${group}` ? [] : switches,
      );

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
let now = { way: '', round: 0 };
const write = (row: object) => {
  appendFileSync(MEASURE_OUT, `${JSON.stringify({ ...now, ...row })}\n`);
};

let site: http.Server;
let port = 0;
let root = '';
let started = 0;
let queue: string[] = [];
let ended = false;
const sockets = new Set<Socket>();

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
  const chunks: Buffer[] = [];
  request.on('error', () => undefined);
  request.on('data', (chunk: Buffer) => chunks.push(chunk));
  request.on('end', () => {
    if (raw.startsWith('/') || ![HOST, OTHER].includes(url.hostname)) {
      response.writeHead(403).end();
      return;
    }
    if (request.method === 'POST') {
      let said: object = {};
      if (url.pathname === '/next') {
        const to = queue.shift() ?? null;
        ended = to === null;
        said = { to };
      } else {
        const body = JSON.parse(Buffer.concat(chunks).toString('utf8')) as object;
        write({ row: url.pathname.slice(1), ...body });
      }
      response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(said));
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
  const known = [...ALWAYS, ...Object.values(GROUPS).flat()];
  const missed = CHROME_SWITCHES.filter((one) => !known.includes(one));
  if (missed.length > 0) {
    throw new Error(`in no group: ${missed.join(' ')}`);
  }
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
});

afterAll(async () => {
  for (const socket of sockets) {
    socket.destroy();
  }
  await new Promise((resolve) => site.close(resolve));
  await removeTempFolder(root);
}, 120_000);

/** Starts Chrome at an address, and gives what ends it. */
async function begin(display: string, way: string, address: string) {
  started += 1;
  const folder = path.join(root, `browser${String(started)}`);
  const profile = path.join(folder, 'profile');
  await mkdir(path.join(profile, 'Default'), { recursive: true });
  const place = {
    left: 0,
    top: PANEL,
    right: WIDTH,
    bottom: HEIGHT,
    maximized: false,
    work_area_left: 0,
    work_area_top: PANEL,
    work_area_right: WIDTH,
    work_area_bottom: HEIGHT,
  };
  // The window's place is where Kage writes it, in every way.
  await writeFile(
    path.join(profile, 'Default', 'Preferences'),
    JSON.stringify({ browser: { window_placement: place } }),
  );
  const child = spawn(
    '/opt/google/chrome/chrome',
    [
      `--user-data-dir=${profile}`,
      ...ALWAYS,
      ...switchesOf(way),
      // The page opens its windows with nobody's click.
      '--disable-popup-blocking',
      '--lang=de-DE',
      `--proxy-server=http://127.0.0.1:${String(port)}`,
      '--proxy-bypass-list=<-loopback>',
      address,
    ],
    {
      env: {
        PATH: process.env['PATH'] ?? '/usr/bin:/bin',
        HOME: folder,
        LANG: 'de_DE.UTF-8',
        LANGUAGE: 'de_DE',
        TZ: 'Europe/Berlin',
        DISPLAY: display,
      },
      stdio: 'ignore',
      detached: true,
    },
  );
  const over = new Promise<void>((resolve) => {
    child.once('exit', () => {
      resolve();
    });
    child.once('error', () => {
      resolve();
    });
  });
  return async () => {
    if (child.pid !== undefined && child.exitCode === null && child.signalCode === null) {
      try {
        process.kill(-child.pid, 'SIGKILL');
      } catch {
        // It ended meanwhile.
      }
    }
    await over;
  };
}

const at = (rest: string, host = HOST) => `http://${host}${rest}`;

it(
  'measures the switches',
  async () => {
    const displays = new DisplayPool();
    const { number, display } = await displays.start(
      { width: WIDTH, height: HEIGHT, depth: 24 },
      {
        layout: keyboardLayoutOf('de-DE', 'linux'),
        workArea: { x: 0, y: PANEL, width: WIDTH, height: HEIGHT - PANEL },
      },
    );
    try {
      for (let round = 0; round < ROUNDS; round += 1) {
        // Each way is at another place in every round.
        const turn = (round * 3) % WAYS.length;
        for (const way of [...WAYS.slice(turn), ...WAYS.slice(0, turn)]) {
          now = { way, round };
          write({ row: 'switches', switches: switchesOf(way) });
          queue = [
            ...['same', 'other'].flatMap((kind) =>
              Array.from({ length: PAGES }, (_, n) =>
                at(
                  `/plain?kind=${kind}&goes&n=${String(n)}&slow=400`,
                  kind === 'other' && n % 2 === 0 ? OTHER : HOST,
                ),
              ),
            ),
            ...(way === 'all' || way === 'none'
              ? [
                  at(
                    `/opens?kind=popup&goes&count=${String(WINDOWS)}&features=${encodeURIComponent('width=420,height=310')}`,
                  ),
                ]
              : []),
          ];
          ended = false;
          const stop = await begin(display.name, way, at('/plain?kind=first&goes'));
          for (const until = Date.now() + 240_000; !ended && Date.now() < until; ) {
            await sleep(100);
          }
          if (!ended) {
            write({ row: 'lost', what: `${String(queue.length)} pages were left` });
          }
          await stop();
        }
      }
    } finally {
      await display.stop();
      displays.release(number);
    }
  },
  2 * 3_600_000,
);
