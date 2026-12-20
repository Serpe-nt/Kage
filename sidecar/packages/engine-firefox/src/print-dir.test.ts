import { spawn, spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { silentLog } from '@kage/engine-core';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import {
  dropLeftPrintDirs,
  dropPrintDir,
  makePrintDir,
  printDirBytes,
  printDirName,
} from './print-dir.js';

describe('where a browser prints (F262)', () => {
  let root = '';
  beforeEach(async () => {
    root = await mkdtemp(path.join(tmpdir(), 'kage-print-dir-'));
  });
  const made = async () => {
    const directory = printDirName(root);
    await makePrintDir(directory);
    return directory;
  };
  afterEach(async () => {
    await rm(root, { recursive: true, force: true });
  });

  it('is a directory of the browser’s own, for nobody else to read', async () => {
    const [one, other] = await Promise.all([made(), made()]);
    expect(one).not.toBe(other);
    expect(path.dirname(one)).toBe(root);
    expect((await stat(one)).mode & 0o777).toBe(0o700);
    // In the image it is /tmp: short, whatever Firefox puts below it.
    expect(path.basename(one).length).toBeLessThan(32);
    await writeFile(path.join(one, 'page.pdf'), Buffer.alloc(1_000));
    await writeFile(path.join(one, 'ABC123.tmp'), Buffer.alloc(24));
    await writeFile(path.join(one, 'mozilla-temp-1'), Buffer.alloc(5_000));
    expect(printDirBytes(one)).toBe(1_024);
    await dropPrintDir(one);
    expect(await readdir(root)).toEqual([path.basename(other)]);
    expect(printDirBytes(one)).toBe(0);
    await dropPrintDir(other);
  });

  it('is removed when its sidecar was killed, and stays while the sidecar or the browser runs', async () => {
    const mine = await made();
    // An earlier process of the same id: a container that started again.
    const before = path.join(root, `kage-print-${String(process.pid)}-00000001`);
    const gone = spawnSync('true').pid;
    const left = path.join(root, `kage-print-${String(gone)}-00000002`);
    const used = path.join(root, `kage-print-${String(gone)}-00000003`);
    const sidecar = spawn('sleep', ['60']);
    const browser = spawn('sleep', ['60'], { env: { ...process.env, TMPDIR: used } });
    const alive = path.join(root, `kage-print-${String(sidecar.pid)}-00000004`);
    const foreign = path.join(root, 'kage-print-of-somebody');
    try {
      await Promise.all([before, left, used, alive, foreign].map((directory) => mkdir(directory)));
      await writeFile(path.join(left, 'page.pdf'), '%PDF');
      await dropLeftPrintDirs(silentLog, root);
      expect((await readdir(root)).sort()).toEqual(
        [mine, used, alive, foreign].map((directory) => path.basename(directory)).sort(),
      );
    } finally {
      sidecar.kill();
      browser.kill();
      await dropPrintDir(mine);
    }
  });
});
