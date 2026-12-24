import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';

const source = fileURLToPath(new URL('./fixture-site.ts', import.meta.url));

/** How long a step may take that takes a fraction of a second. */
const LIMIT_MS = 15_000;

/** What `awaited` gives, or `otherwise` once the limit is past. */
async function within<T>(awaited: Promise<T>, otherwise: string): Promise<T | string> {
  let timer: NodeJS.Timeout | undefined;
  const limit = new Promise<string>((resolve) => {
    timer = setTimeout(resolve, LIMIT_MS, otherwise);
  });
  try {
    return await Promise.race([awaited, limit]);
  } finally {
    clearTimeout(timer);
  }
}

describe('the fixture site a test starts (F442)', () => {
  it('ends with the process that started it, even one that was killed', async () => {
    // The site holds the error output of its starter: that output closes
    // when both of them are gone, and not before.
    const starter = spawn(
      process.execPath,
      [
        '--input-type=module',
        '-e',
        `const { startFixtureSite } = await import(${JSON.stringify(source)});
         const site = await startFixtureSite();
         console.log((await site.requests()).length);`,
      ],
      // A group of its own, so that a site that stays can be ended below.
      { detached: true, stdio: ['ignore', 'pipe', 'pipe'] },
    );
    let said = '';
    starter.stderr.on('data', (chunk: Buffer) => (said += chunk.toString()));
    const closed = once(starter, 'close').then(() => 'gone');
    try {
      const answered = once(starter.stdout, 'data').then(([chunk]) => String(chunk).trim());
      expect(await within(Promise.race([answered, closed]), 'no answer'), said).toBe('0');
      starter.kill('SIGKILL');
      expect(await within(closed, 'the site stayed')).toBe('gone');
    } finally {
      try {
        if (starter.pid !== undefined) {
          process.kill(-starter.pid, 'SIGKILL');
        }
      } catch {
        // None of them is left.
      }
    }
  }, 40_000);
});
