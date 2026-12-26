/**
 * The wrapper Chrome is started through: one browser at a time on a profile,
 * and what a killed one left is no lock for the next (F515).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { chmod, mkdir, mkdtemp, readlink, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { CHROME_WRAPPER } from './engine.js';

/** What a Chrome of another container leaves in the profile when it is killed. */
const LEFT = {
  SingletonLock: '0f1e2d3c4b5a-31',
  SingletonCookie: '1234567890123456789',
  SingletonSocket: '/tmp/.org.chromium.Chromium.gone/SingletonSocket',
};

describe('the lock of a profile (F515)', () => {
  let root = '';
  let profile = '';
  const started: ChildProcess[] = [];

  beforeEach(async () => {
    root = await mkdtemp(path.join(tmpdir(), 'kage-lock-'));
    profile = path.join(root, 'user-data');
    await mkdir(profile);
    // Says that it runs, and runs until it is killed.
    const chrome = path.join(root, 'chrome');
    await writeFile(chrome, '#!/bin/sh\necho runs\nexec sleep 60\n');
    await chmod(chrome, 0o755);
  });
  afterEach(async () => {
    started.splice(0).forEach((child) => child.kill('SIGKILL'));
    await rm(root, { recursive: true, force: true });
  });

  /** Starts a browser on the profile: itself, and what it said first or ended with. */
  const start = async () => {
    const child = spawn(CHROME_WRAPPER, [], {
      stdio: ['ignore', 'pipe', 'ignore'],
      env: {
        PATH: process.env['PATH'],
        KAGE_CHROME: path.join(root, 'chrome'),
        KAGE_PROFILE: profile,
      },
    });
    started.push(child);
    const outcome = await Promise.race([
      once(child.stdout, 'data').then(([said]) => String(said).trim()),
      once(child, 'exit').then(([code]) => Number(code)),
    ]);
    return { child, outcome };
  };
  const leave = async () => {
    for (const [name, target] of Object.entries(LEFT)) {
      await symlink(target, path.join(profile, name));
    }
  };
  const left = () =>
    Promise.all(
      Object.keys(LEFT).map((name) => readlink(path.join(profile, name)).catch(() => null)),
    );

  it('clears what a browser of another container left', async () => {
    await leave();
    expect((await start()).outcome).toBe('runs');
    expect(await left()).toEqual([null, null, null]);
  });

  it('never clears that of a browser that still runs, and starts no other', async () => {
    const first = await start();
    expect(first.outcome).toBe('runs');
    // Its own: whatever host it names, the browser that wrote it is there.
    await leave();
    expect((await start()).outcome).toBe(75);
    expect(await left()).toEqual(Object.values(LEFT));
    // Killed, it has no lock any more.
    first.child.kill('SIGKILL');
    expect((await start()).outcome).toBe('runs');
    expect(await left()).toEqual([null, null, null]);
  }, 20_000);

  it('waits for a browser that is about to end', async () => {
    const first = await start();
    let killed = false;
    setTimeout(() => (killed = first.child.kill('SIGKILL')), 1000);
    expect((await start()).outcome).toBe('runs');
    expect(killed).toBe(true);
  }, 20_000);
});
