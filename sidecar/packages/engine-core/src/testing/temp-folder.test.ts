import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { removeTempFolder } from './temp-folder.js';

let folder: string;

beforeEach(async () => {
  folder = await mkdtemp(path.join(tmpdir(), 'kage-temp-folder-'));
});

afterEach(async () => {
  vi.restoreAllMocks();
  await rm(folder, { recursive: true, force: true });
});

describe('the temporary folder of a suite (F478)', () => {
  it('goes with all that is in it, and without a word', async () => {
    const said = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    await mkdir(path.join(folder, 'personas', 'first'), { recursive: true });
    await writeFile(path.join(folder, 'personas', 'first', 'prefs.js'), 'x');
    await removeTempFolder(folder);
    expect(existsSync(folder)).toBe(false);
    // One that is gone already, and one that was never made.
    await removeTempFolder(folder);
    await removeTempFolder(undefined);
    expect(said).not.toHaveBeenCalled();
  });

  it('is tried again where it does not go at once', async () => {
    const said = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    const above = path.join(folder, 'above');
    await writeFile(above, 'x');
    const removed = removeTempFolder(path.join(above, 'folder'));
    await sleep(100);
    await rm(above);
    await mkdir(path.join(above, 'folder'), { recursive: true });
    await removed;
    expect(existsSync(path.join(above, 'folder'))).toBe(false);
    expect(said).not.toHaveBeenCalled();
  });

  it('is a line in the output and no failure where it cannot be removed', async () => {
    const said = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    const file = path.join(folder, 'file');
    await writeFile(file, 'x');
    // What lies below a file can neither be found nor removed.
    const below = path.join(file, 'folder');
    await expect(removeTempFolder(below)).resolves.toBeUndefined();
    expect(said).toHaveBeenCalledOnce();
    expect(said.mock.calls[0]?.[0]).toContain(`${below} stays behind: Error: ENOTDIR`);
  });
});
