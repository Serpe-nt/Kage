/**
 * What a page of a Chrome persona is told of its focus, case by case, for the
 * same page a browser nobody drives is measured with (reference.sh). Copied
 * beside the engine's sources by run.sh.
 *
 * MEASURE_OUT the file, MEASURE_LABEL what each row is called, MEASURE_WHAT
 * `cases`, `clicks` or `behind`, MEASURE_NUMBER the round or how many clicks.
 */
import { appendFileSync, readFileSync } from 'node:fs';
import { mkdtemp } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { FlowEvent, FlowRequest } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type Engine,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder, startTestProxy } from '@kage/engine-core/testing';
import { afterAll, beforeAll, it } from 'vitest';

import { createEngine } from './index.js';

const {
  MEASURE_OUT = '',
  MEASURE_LABEL = '',
  MEASURE_DIR = '',
  MEASURE_WHAT = '',
  MEASURE_NUMBER = '1',
} = process.env;
const NUMBER = Number(MEASURE_NUMBER);
const LANGUAGES = ['de-DE', 'de', 'en'];
const PAGE = readFileSync(path.join(MEASURE_DIR, 'page.html'));
const OTHERS: Readonly<Record<string, string>> = {
  '/opened': '<title>opened</title>opened',
  '/closes': '<title>closes</title><script>setTimeout(close, 700)</script>',
  // Counts by a timer of its own what a step waits for, with a tab in front whose site does not answer.
  '/counts': `<!doctype html><title>counts</title><button id=tab style="width:600px;height:90px">tab</button><script>
    document.getElementById('tab').onclick = () => { open('/held', '_blank'); let n = 0; const t = setInterval(() => { if (++n === 10) { clearInterval(t); document.body.dataset.counted = ''; } }, 50); };
  </script>`,
};

const logs = new Map<string, unknown[]>();
const say = (row: object) => {
  appendFileSync(MEASURE_OUT, `${JSON.stringify({ label: MEASURE_LABEL, ...row })}\n`);
};

let server: Server;
let proxy: Awaited<ReturnType<typeof startTestProxy>>;
let engine: Engine;
let root = '';
let persona: FingerprintDocument;

beforeAll(async () => {
  server = createServer((request, response) => {
    const url = new URL(request.url ?? '/', 'http://x');
    if (url.pathname === '/held') {
      return;
    }
    let body = '';
    request.on('data', (chunk: Buffer) => (body += chunk.toString()));
    request.on('end', () => {
      if (url.pathname === '/say') {
        const run = url.searchParams.get('run') ?? '';
        const { log } = JSON.parse(body) as { log: unknown[] };
        if (log.length >= (logs.get(run)?.length ?? 0)) {
          logs.set(run, log);
        }
        response.end();
        return;
      }
      response.writeHead(200, { 'content-type': 'text/html' });
      response.end(OTHERS[url.pathname] ?? PAGE);
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  proxy = await startTestProxy({ httpPort: (server.address() as AddressInfo).port });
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
      screen: { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 },
    })
  ).fingerprint as FingerprintDocument;
}, 120_000);

afterAll(async () => {
  await engine.close();
  await proxy.stop();
  server.closeAllConnections();
  server.close();
  await removeTempFolder(root);
}, 120_000);

let opened = 0;
/** Runs a flow in a context of its own, and says what the page of that run had heard as the last step was over. */
async function flowOf(run: string, actions: FlowRequest['actions']) {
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
  const events: FlowEvent[] = [];
  let log: unknown[] = [];
  try {
    await context.flow(
      {
        actions,
        capture: {
          dom: false,
          raw: false,
          xhr: null,
          console: false,
          screenshot: null,
          pdf: null,
        },
        timeout_ms: 1_200_000,
      },
      {
        artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
        defaultArtifactPrefix: 'measure',
      },
      (event) => {
        events.push(event);
        if (event.type === 'step') {
          log = logs.get(run) ?? [];
        }
      },
    );
  } catch (error) {
    // What a run came to is the measurement: the next one goes on.
    return { events, log, errors: [String(error)], worn: context.worn };
  } finally {
    await context.close();
  }
  const errors = events.flatMap((event) =>
    event.type === 'step' && event.error !== null ? [event.error] : [],
  );
  return { events, log, errors, worn: context.worn };
}

type Action = FlowRequest['actions'][number];
const rest = (ms: number): Action => ({ action: 'wait_for', ms });
const goto = (address: string): Action => ({
  action: 'goto',
  url: `http://focus.localhost${address}`,
});
const click = (selector: string): Action => ({ action: 'click', selector });

it.runIf(MEASURE_WHAT === 'cases')(
  'says what a page hears, case by case',
  async () => {
    for (const first of ['fresh', 'clicked']) {
      for (const [what, back] of [
        ['none', 'stay'],
        ['nothing', 'stay'],
        ['self', 'stay'],
        ['tab', 'switch'],
        ['window', 'switch'],
      ] as const) {
        const run = [first, what, back, NUMBER].join('.');
        const { log, errors, worn } = await flowOf(run, [
          goto(`/?run=${run}`),
          rest(800),
          ...(first === 'clicked' ? [click('#nothing'), rest(1_000)] : []),
          ...(what === 'none' ? [] : [click(`#${what}`)]),
          rest(1_500),
          // Whether the page has its focus back after a window that closed itself, by the next click at the latest.
          ...(what === 'self' ? [click('#nothing')] : []),
          rest(2_500),
        ]);
        say({ run, log, errors, worn });
      }
    }
  },
  900_000,
);

it.runIf(MEASURE_WHAT === 'clicks')(
  'makes no sound of a click that opens nothing',
  async () => {
    const run = 'many.nothing.stay.kage';
    const { log, errors, worn } = await flowOf(run, [
      goto(`/?run=${run}`),
      rest(500),
      ...Array.from({ length: NUMBER }, () => click('#nothing')),
      rest(1_500),
    ]);
    say({ run, log, errors, worn });
  },
  1_300_000,
);

it.runIf(MEASURE_WHAT === 'behind')(
  'reads, draws and prints a page behind a tab, and waits for it',
  async () => {
    const steps: Readonly<Record<string, Action>> = {
      read: {
        action: 'extract',
        capture: {
          dom: true,
          raw: false,
          xhr: null,
          console: false,
          screenshot: null,
          pdf: null,
        },
      },
      screenshot: { action: 'screenshot', options: {} },
      pdf: { action: 'pdf', options: {} },
      waits: { action: 'wait_for', selector: 'body[data-counted]' },
    };
    for (let round = 1; round <= NUMBER; round += 1) {
      for (const [name, action] of Object.entries(steps)) {
        const run = `behind.${name}.step.${String(round)}`;
        const { events, errors, worn } = await flowOf(run, [
          goto('/counts'),
          rest(500),
          click('#tab'),
          action,
          rest(500),
        ]);
        const step = events.flatMap((event) => (event.type === 'step' ? [event] : [])).at(3);
        const capture = step?.capture;
        say({
          run,
          said: {
            ok: step?.ok ?? null,
            dom: capture?.dom_html?.includes('id="tab"') ?? null,
            screenshot: (capture?.screenshot ?? null) !== null,
            pdf: (capture?.pdf ?? null) !== null,
          },
          note: `about ${(Math.round((step?.duration_ms ?? 0) / 500) / 2).toFixed(1)} s`,
          errors,
          worn,
        });
      }
    }
  },
  900_000,
);
