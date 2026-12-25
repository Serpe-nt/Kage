/**
 * Whether Firefox makes a letter of a dead key and the next one, context by
 * context, in every way hooks.mjs knows and in turn, with the browser's own
 * log of its input method beside each. Copied beside the engine's sources by
 * run.sh.
 *
 * MEASURE_OUT the file, MEASURE_LABEL the tree, MEASURE_WHAT the ways by
 * commas, MEASURE_NUMBER how many rounds.
 */
import { execFile } from 'node:child_process';
import { appendFileSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { mkdir, mkdtemp } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';

import {
  ArtifactWriter,
  silentLog,
  type EngineContext,
  type FingerprintDocument,
} from '@kage/engine-core';
import { startTestProxy } from '@kage/engine-core/testing';
import { afterAll, beforeAll, it } from 'vitest';

import { createEngine } from './index.js';

const {
  MEASURE_OUT = '',
  MEASURE_LABEL = '',
  MEASURE_WHAT = '',
  MEASURE_NUMBER = '1',
} = process.env;
const LANGUAGES = ['de-DE', 'de', 'en'];
const TEXT = 'aéb û';
const run = promisify(execFile);

const PAGE = `<!doctype html><meta charset=utf-8><title>compose</title>
<style>input,button{display:block;width:600px;height:60px;margin:20px;font-size:20px}</style>
<input id=one><button id=other>other</button><input id=two>
<script>
const log = []; const t0 = performance.now();
const name = new URLSearchParams(location.search).get('run');
let timer = 0;
const say = () => navigator.sendBeacon('/say?run=' + encodeURIComponent(name), JSON.stringify({ log, one: one.value, two: two.value, has: document.hasFocus() }));
const note = (...what) => { log.push([Math.round(performance.now() - t0), ...what]); clearTimeout(timer); timer = setTimeout(say, 50); };
for (const type of ['keydown', 'compositionstart', 'compositionupdate', 'compositionend', 'input'])
  addEventListener(type, (event) => note(type, event.key ?? event.data ?? null, event.code ?? null, event.isComposing ?? null), true);
for (const type of ['focus', 'blur']) addEventListener(type, (event) => note(type, event.target === window ? 'window' : event.target.id ?? ''), true);
note('loaded');
</script>`;

interface Said {
  readonly log: unknown[];
  readonly one: string;
  readonly two: string;
  readonly has: boolean;
}
const said = new Map<string, Said>();
let server: Server;
let proxy: Awaited<ReturnType<typeof startTestProxy>>;
let engine: Awaited<ReturnType<typeof createEngine>>;
let root = '';
let persona: FingerprintDocument;

beforeAll(async () => {
  server = createServer((request, response) => {
    const url = new URL(request.url ?? '/', 'http://x');
    let body = '';
    request.on('data', (chunk: Buffer) => (body += chunk.toString()));
    request.on('end', () => {
      if (url.pathname === '/say') {
        const name = url.searchParams.get('run') ?? '';
        const now = JSON.parse(body) as Said;
        if (now.log.length >= (said.get(name)?.log.length ?? 0)) {
          said.set(name, now);
        }
        response.end();
        return;
      }
      response.writeHead(200, { 'content-type': 'text/html' });
      response.end(PAGE);
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  proxy = await startTestProxy({ httpPort: (server.address() as AddressInfo).port });
  root = await mkdtemp(path.join(tmpdir(), 'kage-measure-'));
  engine = await createEngine({
    personasDir: path.join(root, 'personas'),
    allowCrossOsClaims: true,
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
  } as never);
  persona = (
    await engine.generatePersona({
      seed: 'ab'.repeat(32),
      claimed_os: 'windows',
      languages: LANGUAGES,
      generator: 'camoufox-js',
      screen: { max_width: 1920, max_height: 1080 },
    } as never)
  ).fingerprint as FingerprintDocument;
}, 120_000);

afterAll(async () => {
  await engine.close();
  await proxy.stop();
  server.closeAllConnections();
  server.close();
}, 120_000);

/** What the display says of the window that has its keys, and of itself. */
async function displayOf(context: EngineContext): Promise<string[]> {
  const { display } = (context as unknown as { parts: { display: string } }).parts;
  const ask = (program: string, ...given: string[]) =>
    run(program, given, { env: { ...process.env, DISPLAY: display } }).then(
      ({ stdout }) => stdout.trim().replaceAll('\n', ' | '),
      (error: unknown) => String(error).split('\n')[0] ?? '',
    );
  const window = await ask('xdotool', 'getwindowfocus');
  return [
    window,
    await ask('xprop', '-id', window, 'WM_STATE', '_NET_WM_STATE', 'WM_CLASS'),
    await ask('xprop', '-root', '_NET_SUPPORTING_WM_CHECK'),
  ];
}

let opened = 0;
async function once(way: string, round: number): Promise<void> {
  opened += 1;
  const name = [way === '' ? 'as it is' : way, round].join('.');
  const logs = path.join(path.dirname(MEASURE_OUT), 'logs');
  await mkdir(logs, { recursive: true });
  const file = `${MEASURE_LABEL}-${name.replaceAll(' ', '-')}`;
  process.env['KAGE_MEASURE'] = way;
  process.env['KAGE_MEASURE_LOG'] = path.join(root, file);
  const row: Record<string, unknown> = { label: MEASURE_LABEL, run: `compose.${name}` };
  let context: EngineContext | null = null;
  const began = Date.now();
  try {
    context = await engine.openContext({
      persona_id: `0199c1f2-6b7a-7c3e-9d41-${String(opened).padStart(12, '0')}`,
      fingerprint: persona,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'de-DE',
      languages: LANGUAGES,
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: persona.native.screen,
      profile_dir: `personas/p${String(opened)}`,
    } as never);
    row['opened'] = Date.now() - began;
    row['display'] = await displayOf(context);
    await context.flow(
      {
        behavior: { seed: 'cd'.repeat(32), typos: false },
        timeout_ms: 90_000,
        actions: [
          { action: 'goto', url: `http://compose.localhost/?run=${encodeURIComponent(name)}` },
          { action: 'click', selector: '#one' },
          { action: 'type', selector: '#one', text: TEXT },
          { action: 'click', selector: '#other' },
          { action: 'click', selector: '#two' },
          { action: 'type', selector: '#two', text: TEXT },
          { action: 'wait_for', ms: 500 },
        ],
        capture: { dom: false, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
      } as never,
      { artifacts: new ArtifactWriter(path.join(root, 'artifacts')), defaultArtifactPrefix: 'm' },
      (event) => {
        if (event.type === 'step' && event.error !== null) {
          row['errors'] = event.error;
        }
      },
    );
    // The same keys by another hand than Kage's, in the field that has the focus.
    const { display } = (context as unknown as { parts: { display: string } }).parts;
    const before = said.get(name)?.two ?? '';
    await run('xdotool', ['key', '--delay', '90', 'dead_acute', 'e'], {
      env: { ...process.env, DISPLAY: display },
    });
    await new Promise((resolve) => setTimeout(resolve, 600));
    row['note'] = `xdotool made ${JSON.stringify((said.get(name)?.two ?? '').slice(before.length))}`;
  } catch (error) {
    row['errors'] = String(error);
  } finally {
    await context?.close();
  }
  const page = said.get(name);
  row['said'] = { one: page?.one ?? null, two: page?.two ?? null, has: page?.has ?? null };
  row['events'] = page?.log ?? [];
  appendFileSync(MEASURE_OUT, `${JSON.stringify(row)}\n`);
  // The browser's own process says it all; it is one file of several.
  for (const one of readdirSync(root).filter((entry) => entry.startsWith(file))) {
    const text = readFileSync(path.join(root, one), 'utf8');
    if (text.includes('IMEHandler')) {
      writeFileSync(path.join(logs, one.replace('.moz_log', '.txt')), text.slice(0, 400_000));
    }
  }
}

it('writes down what each context makes of the dead keys', async () => {
  for (let round = 1; round <= Number(MEASURE_NUMBER); round += 1) {
    for (const way of MEASURE_WHAT.split(',')) {
      await once(way, round);
    }
  }
}, 1_500_000);
