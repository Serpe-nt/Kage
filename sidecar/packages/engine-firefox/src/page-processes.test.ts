import { spawn, type ChildProcess } from 'node:child_process';
import { copyFile, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { PageProcesses, type PageProcess } from './page-processes.js';

// A process is named after its file: these are `sleep` and a shell.
describe('the processes of a browser that hold pages (F262)', () => {
  let root = '';
  let browsers: ChildProcess[];

  /** Starts a browser with processes of the given names. */
  const start = async (printDir: string, names: readonly string[]): Promise<PageProcesses> => {
    const script = [...names.map((name) => `"${root}/${name}" 60 &`), 'wait'].join('\n');
    browsers.push(
      spawn(path.join(root, 'camoufox-bin'), ['-c', script], {
        env: { PATH: process.env['PATH'], TMPDIR: printDir },
        stdio: 'ignore',
      }),
    );
    const processes = new PageProcesses(printDir);
    await expect
      .poll(() => named(processes.now()).length)
      .toBe(names.filter((name) => name.includes('Web Co')).length);
    return processes;
  };
  const named = (found: readonly PageProcess[]) => found.map(({ name }) => name).sort();
  const end = (found: readonly PageProcess[]) => {
    for (const { pid } of found) {
      process.kill(pid, 'SIGKILL');
    }
  };

  beforeEach(async () => {
    browsers = [];
    root = await mkdtemp(path.join(tmpdir(), 'kage-processes-'));
    await copyFile('/bin/sh', path.join(root, 'camoufox-bin'));
    for (const name of ['Web Content', 'Isolated Web Co', 'forkserver', 'WebExtensions', 'New']) {
      await copyFile('/bin/sleep', path.join(root, name));
    }
  });
  afterEach(async () => {
    for (const { pid } of [...browsers]) {
      // What it started ends as it does: the shell waits for them.
      spawn('pkill', ['-KILL', '-P', String(pid)]);
    }
    await Promise.all(
      browsers.map((browser) => new Promise((resolve) => browser.once('exit', resolve))),
    );
    await rm(root, { recursive: true, force: true });
  });

  it('are told from its others, and from those of another browser', async () => {
    const one = await start('/tmp/one', ['Web Content', 'forkserver', 'WebExtensions']);
    const two = await start('/tmp/two', ['Isolated Web Co', 'Web Content']);
    expect(named(one.now())).toEqual(['Web Content']);
    expect(named(two.now())).toEqual(['Isolated Web Co', 'Web Content']);
    expect(one.since(one.now())).toEqual([]);
    // The number alone is not the process.
    expect(one.since(one.now().map((found) => ({ ...found, started: '0' })))).toHaveLength(1);
  });

  it('are waited for until only a new one is left', async () => {
    const processes = await start('/tmp/one', ['Web Content', 'Web Content']);
    const [before, fresh] = processes.now();
    const ended: string[] = [];
    if (before === undefined || fresh === undefined) {
      throw new Error('two were started');
    }
    const only = processes.outlive([before], 5_000, ({ name }) => ended.push(name));
    end([before]);
    expect(await only).toBe(true);
    expect(ended).toEqual([]);
    expect(processes.now()).toEqual([fresh]);
  });

  it('are ended where they stay, no new one and no other browser’s', async () => {
    const processes = await start('/tmp/one', ['Web Content', 'Isolated Web Co', 'Web Content']);
    const other = await start('/tmp/two', ['Web Content']);
    const all = processes.now();
    const before = all.slice(0, 2);
    const ended: number[] = [];
    expect(await processes.outlive(before, 200, ({ pid }) => ended.push(pid))).toBe(true);
    expect(ended).toEqual(before.map(({ pid }) => pid));
    expect(processes.now()).toEqual(all.slice(2));
    expect(other.now()).toHaveLength(1);
  });

  it('are not left alone where another new one, one of an unknown name or no new one is there', async () => {
    const processes = await start('/tmp/one', ['Web Content', 'Web Content', 'forkserver']);
    expect(await processes.outlive([], 50, () => undefined)).toBe(false);
    expect(await processes.outlive(processes.now(), 50, () => undefined)).toBe(false);
    expect(processes.now()).toEqual([]);
    const unknown = await start('/tmp/two', ['Web Content']);
    const ended: string[] = [];
    browsers.push(
      spawn(
        path.join(root, 'camoufox-bin'),
        ['-c', `"${root}/New" 60 & "${root}/Web Content" 60`],
        {
          env: { TMPDIR: '/tmp/three' },
          stdio: 'ignore',
        },
      ),
    );
    const three = new PageProcesses('/tmp/three');
    await expect.poll(() => three.now().length).toBe(2);
    const strange = three.now().filter(({ name }) => name === 'New');
    expect(await three.outlive(strange, 50, ({ name }) => ended.push(name))).toBe(false);
    expect(ended).toEqual([]);
    expect(unknown.now()).toHaveLength(1);
  });
});
