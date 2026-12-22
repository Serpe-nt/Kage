import { randomBytes } from 'node:crypto';
import { mkdir, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { EngineLog } from './engine.js';

const PREFIX = 'kage-downloads-';

/** The directories of this process's browsers. */
const own = new Set<string>();

/**
 * Makes the directory one browser saves files into, which no other has. It
 * lies in the sidecar's temporary directory, never in a profile, and goes
 * with its browser (`Downloads.close`).
 */
export async function makeDownloadDir(root: string = tmpdir()): Promise<string> {
  const name = `${PREFIX}${String(process.pid)}-${randomBytes(4).toString('hex')}`;
  const directory = path.join(root, name);
  own.add(directory);
  await mkdir(directory, { mode: 0o700 });
  return directory;
}

/** Whether a process of that id runs. */
function runs(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
}

/**
 * Removes the directories a sidecar that was killed left behind, and the
 * files in them. One of a sidecar that still runs stays: a process id tells,
 * so two sidecars must not share one temporary directory from containers of
 * their own.
 */
export async function dropLeftDownloadDirs(log: EngineLog, root: string = tmpdir()): Promise<void> {
  for (const name of await readdir(root).catch(() => [])) {
    const pid = new RegExp(`^${PREFIX}(\\d+)-[0-9a-f]{8}$`).exec(name)?.[1];
    const directory = path.join(root, name);
    // A container that starts again gives the sidecar the same process id.
    const another = Number(pid) !== process.pid;
    if (pid === undefined || own.has(directory) || (another && runs(Number(pid)))) {
      continue;
    }
    await rm(directory, { recursive: true, force: true }).then(
      () => {
        log.info({ directory }, 'a left directory of saved files was removed');
      },
      (error: unknown) => {
        log.warn({ err: error, directory }, 'a left directory of saved files was not removed');
      },
    );
  }
}
