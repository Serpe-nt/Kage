import { createServer, type Server } from 'node:net';

import { DISPLAY_RANGE, FIRST_DISPLAY, isDisplayFree } from '../display.js';

/** Display numbers that belong to one test file for as long as it runs. */
export interface OwnDisplays {
  readonly numbers: readonly number[];
  /** Whether a number is one of these and unused: for a `DisplayPool` that is to hand out no other. */
  readonly isFree: (display: number) => boolean;
  /** Gives the numbers back. The end of the process does so too. */
  release(): Promise<void>;
}

/**
 * Holds `display` for this process: an abstract Unix socket of its name,
 * which one process at a time can listen on and the kernel gives back when
 * that one ends, however it ends. `null` where another holds it.
 */
function claim(display: number): Promise<Server | null> {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once('error', (error: NodeJS.ErrnoException) => {
      if (error.code === 'EADDRINUSE') {
        resolve(null);
      } else {
        reject(error);
      }
    });
    server.listen({ path: `\0kage-test-display-${String(display)}` }, () => {
      server.unref();
      resolve(server);
    });
  });
}

/**
 * Display numbers for a test that names one itself, or says which one comes
 * next (F376). A number that was free a moment ago may be another suite's
 * by the time a server is started on it: `DisplayPool.start`, which the
 * engines use, goes on to the next one then, a test that asked for that
 * number fails.
 *
 * They are taken from the top of the range. The pools of the engines count
 * from its bottom and know nothing of a claim.
 *
 * @throws when so many are not to be had.
 */
export async function ownDisplays(count: number): Promise<OwnDisplays> {
  const held = new Map<number, Server>();
  const release = async () => {
    const servers = [...held.values()];
    held.clear();
    await Promise.all(
      servers.map(
        (server) =>
          new Promise<void>((resolve) =>
            server.close(() => {
              resolve();
            }),
          ),
      ),
    );
  };
  for (
    let display = FIRST_DISPLAY + DISPLAY_RANGE - 1;
    display >= FIRST_DISPLAY && held.size < count;
    display -= 1
  ) {
    const server = isDisplayFree(display) ? await claim(display) : null;
    if (server !== null) {
      held.set(display, server);
    }
  }
  if (held.size < count) {
    await release();
    throw new Error(`no ${String(count)} display numbers are free for a test`);
  }
  return {
    numbers: [...held.keys()].sort((a, b) => a - b),
    isFree: (display) => held.has(display) && isDisplayFree(display),
    release,
  };
}
