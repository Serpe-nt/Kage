import { spawn, type ChildProcess } from 'node:child_process';
import { chmod, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { silentLog, type FingerprintDocument } from '@kage/engine-core';
import { chromium, type BrowserContext } from 'patchright';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

import { BrowserProcess } from './browser-process.js';
import { ChromiumEngine, allowedCpus } from './index.js';

const never = () => new Promise<never>(() => undefined);
const outcomeOf = (work: Promise<unknown>) =>
  work.then(
    (value) => value,
    (error: unknown) => (error as Error).message,
  );

describe('the browser’s process while a browser is made ready (F285)', () => {
  const MINE = '--user-data-dir=/profiles/mine';
  const children: ChildProcess[] = [];
  const watches: BrowserProcess[] = [];

  /** A process that runs until its input ends, then exits with `code`. */
  const start = (argument: string, code = 0) => {
    const child = spawn('/bin/sh', ['-c', `cat > /dev/null; exit ${String(code)}`, argument], {
      stdio: ['pipe', 'ignore', 'ignore'],
    });
    children.push(child);
    return child;
  };
  const ended = (child: ChildProcess) =>
    new Promise<void>((resolve) => {
      child.once('exit', () => {
        resolve();
      });
      child.stdin?.end();
    });
  const watch = (lastWordsMs: number) => {
    const process = new BrowserProcess(MINE, lastWordsMs);
    watches.push(process);
    return process;
  };

  /** Longer than a timer of 0 ms takes that was set by now. */
  const aMoment = () => new Promise((resolve) => setTimeout(resolve, 50));

  afterEach(() => {
    for (const process of watches.splice(0)) {
      process.release();
    }
    for (const child of children.splice(0)) {
      child.kill('SIGKILL');
    }
  });

  it('ends what waits for a browser whose process ended, and says how it ended', async () => {
    const exits = watch(0);
    const first = exits.orEnd(never());
    await ended(start(MINE, 7));
    await expect(first).rejects.toMatchObject({
      code: 'browser_launch_failed',
      message: 'Chrome did not start: its process ended with 7 before it was ready',
    });
    // And what is asked of it after that.
    expect(await outcomeOf(exits.orEnd(never()))).toMatch(/ended with 7/);
    const killed = watch(0);
    const second = killed.orEnd(never());
    const child = start(MINE);
    child.once('spawn', () => child.kill('SIGKILL'));
    expect(await outcomeOf(second)).toMatch(/ended with SIGKILL before it was ready$/);
  });

  it('leaves the driver the last word where it has one', async () => {
    const browser = watch(60_000);
    let say: (error: Error) => void = () => undefined;
    const launch = browser.orEnd(
      new Promise((_resolve, reject) => {
        say = reject;
      }),
    );
    await ended(start(MINE, 1));
    await aMoment();
    say(new Error('the sandbox failed'));
    expect(await outcomeOf(launch)).toBe('the sandbox failed');
    expect(await browser.orEnd(Promise.resolve('ready'))).toBe('ready');
  });

  it('gives a browser that runs and does not become ready its time, and no more once it is ready', async () => {
    const slow = watch(0);
    slow.readyWithin(50);
    expect(await outcomeOf(slow.orEnd(never()))).toBe(
      'Chrome did not start: it had not opened its first tab after 50 ms',
    );
    const ready = watch(0);
    ready.readyWithin(20);
    ready.release();
    const waits = ready.orEnd(never()).then(
      () => 'ended',
      () => 'ended',
    );
    expect(await Promise.race([waits, aMoment().then(() => 'waits')])).toBe('waits');
  });

  it('minds no other process, no first one the driver started again, and none once it is released', async () => {
    const browser = watch(0);
    let failed = false;
    browser.orEnd(never()).catch(() => {
      failed = true;
    });
    await ended(start('--user-data-dir=/profiles/mine-too', 1));
    // Two of its own, as when the driver starts it again: the first one's end is none.
    const first = start(MINE);
    const second = start(MINE);
    await new Promise((resolve) => second.once('spawn', resolve));
    await ended(first);
    await aMoment();
    expect(failed).toBe(false);
    browser.release();
    await ended(second);
    await aMoment();
    expect(failed).toBe(false);
  });
});

/**
 * A stand-in for Chrome that speaks as much of its protocol as the driver
 * needs to come to its first page, answers nothing of that page, and ends:
 * the moment at which patchright-core 1.63.0 waits on for a page that will
 * never be initialized.
 */
const STAND_IN = `
const { writeFileSync } = require('node:fs');
const { Socket } = require('node:net');
const profile = process.argv.find((argument) => argument.startsWith('--user-data-dir=')).slice(16);
writeFileSync(profile + '/pid', String(process.pid));
const answers = new Socket({ fd: 4 });
// A message ends with a zero byte.
const send = (message) => answers.write(JSON.stringify(message) + String.fromCharCode(0));
const page = { targetId: 'T', type: 'page', title: '', url: 'about:blank', attached: true, browserContextId: 'C' };
const dies = profile.includes('/personas/dies/');
let rest = '';
new Socket({ fd: 3 }).on('data', (chunk) => {
  const messages = (rest + chunk).split(String.fromCharCode(0));
  rest = messages.pop();
  for (const { id, method, sessionId } of messages.map((message) => JSON.parse(message))) {
    if (sessionId !== undefined) continue;
    if (method === 'Target.setAutoAttach') {
      send({ method: 'Target.attachedToTarget', params: { sessionId: 'S', targetInfo: page, waitingForDebugger: true } });
    }
    const version = { product: 'Chrome/155.0.0.0', revision: '', userAgent: 'Chrome' };
    send({ id, result: method === 'Browser.getVersion' ? version : {} });
    // Once the driver has read that and waits for the page.
    if (method === 'Target.getTargetInfo' && dies) setTimeout(() => process.kill(process.pid, 'SIGKILL'), 300);
  }
}).on('close', () => process.exit());
`;

describe('a Chrome that ends as it starts (F285)', () => {
  let root: string;
  let engine: ChromiumEngine;
  let fingerprint: FingerprintDocument;

  beforeAll(async () => {
    root = await mkdtemp(path.join(tmpdir(), 'kage-stand-in-'));
    const chrome = path.join(root, 'chrome');
    await writeFile(chrome, `#!${process.execPath}\n${STAND_IN}`);
    await chmod(chrome, 0o755);
    engine = new ChromiumEngine(
      {
        personasDir: root,
        gl: 'llvmpipe',
        selftestPages: [],
        log: silentLog,
      },
      { chromePath: chrome, chromeVersion: '155.0.8059.39', cpus: allowedCpus() },
    );
    // No display: the stand-in shows nothing.
    Object.assign(engine, {
      displays: {
        start: () =>
          Promise.resolve({ number: 99, display: { name: ':99', stop: () => Promise.resolve() } }),
        release: () => undefined,
      },
    });
    const generated = await engine.generatePersona({
      seed: '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac',
      claimed_os: 'linux',
      languages: ['de-DE', 'de'],
      generator: null,
      screen: { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 },
    });
    fingerprint = generated.fingerprint as FingerprintDocument;
  });

  afterAll(async () => {
    await rm(root, { recursive: true, force: true });
  });

  const open = (name: string) =>
    engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint,
      proxy: { server: 'http://127.0.0.1:9', username: 'u', password: 'p' },
      locale: 'de-DE',
      languages: ['de-DE', 'de'],
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: fingerprint.native.screen,
      profile_dir: `personas/${name}`,
    });

  it('fails the start at once, not after the driver’s 60 s, and no other start', async () => {
    // Another persona's browser starts beside it, and is not touched.
    let other = 'still starting';
    const beside = open('lives').then(
      () => (other = 'open'),
      () => (other = 'failed'),
    );
    // In whose words is the driver's to choose, where it has any.
    await expect(open('dies')).rejects.toMatchObject({
      code: 'browser_launch_failed',
      message: expect.stringMatching(/^Chrome did not start: /) as string,
    });
    expect(other).toBe('still starting');
    const pid = await vi.waitFor(async () =>
      Number(await readFile(path.join(root, 'personas/lives/user-data/pid'), 'utf8')),
    );
    expect(pid).toBeGreaterThan(1);
    process.kill(pid, 'SIGKILL');
    expect(await beside).toBe('failed');
  }, 20_000);

  it('starts no second one on a profile, and says why (F515)', async () => {
    const first = open('taken').catch(() => 'ended');
    const pid = await vi.waitFor(async () =>
      Number(await readFile(path.join(root, 'personas/taken/user-data/pid'), 'utf8')),
    );
    expect(pid).toBeGreaterThan(1);
    await expect(open('taken')).rejects.toMatchObject({
      code: 'browser_launch_failed',
      message: 'Chrome did not start: another browser still runs on this profile',
    });
    process.kill(pid, 'SIGKILL');
    expect(await first).toBe('ended');
  }, 20_000);

  it('closes a browser the driver starts after it was given up', async () => {
    const close = vi.fn(() => Promise.resolve());
    let come: (browser: BrowserContext) => void = () => undefined;
    const launch = vi.spyOn(chromium, 'launchPersistentContext').mockImplementation((profile) => {
      spawn('/bin/sh', ['-c', 'exit 1', `--user-data-dir=${profile}`], { stdio: 'ignore' });
      return new Promise((resolve) => {
        come = resolve;
      });
    });
    try {
      await expect(open('late')).rejects.toThrow('its process ended with 1 before it was ready');
    } finally {
      launch.mockRestore();
    }
    expect(close).not.toHaveBeenCalled();
    come({ close } as unknown as BrowserContext);
    await vi.waitFor(() => {
      expect(close).toHaveBeenCalledOnce();
    });
  }, 20_000);
});
