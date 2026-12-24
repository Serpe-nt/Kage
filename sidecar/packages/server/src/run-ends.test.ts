import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, rm } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';

/** The sidecar workspace, where its test runs start. */
const WORKSPACE = fileURLToPath(new URL('../../..', import.meta.url));
const VITEST = path.join(
  path.dirname(createRequire(import.meta.url).resolve('vitest/package.json')),
  'vitest.mjs',
);

/** How long the run may take: it starts vitest and one server, and no browser. */
const LIMIT_MS = 90_000;

/** What this run tells its own workers, and CI its steps: not for another run. */
const OF_THIS_RUN = /^(VITEST|TINYPOOL|KAGE_TEST_PART|NODE_V8_COVERAGE|GITHUB_)/;

describe('a test run whose browser cannot start (F442)', () => {
  // The end-to-end file starts the fixture site before the browser, and its
  // clean-up fails where the browser never came, before it stops the site.
  // It refuses to run as root before it starts anything. That the site ends
  // with its starter, engine-core's `fixture-site.test.ts` holds by itself.
  it.skipIf(process.getuid?.() === 0)(
    'fails and ends by itself',
    async () => {
      const temporary = await mkdtemp(path.join(tmpdir(), 'kage-run-ends-'));
      const run = spawn(
        process.execPath,
        [
          VITEST,
          'run',
          '--reporter=default',
          '--project',
          'rest',
          'packages/server/src/e2e.integration.test.ts',
        ],
        {
          cwd: WORKSPACE,
          env: {
            ...Object.fromEntries(
              Object.entries(process.env).filter(([name]) => !OF_THIS_RUN.test(name)),
            ),
            SIDECAR_CHROME_PATH: '/nonexistent/chrome',
            TMPDIR: temporary,
          },
          // A group of its own, so that a run that hangs can be ended whole.
          detached: true,
          stdio: ['ignore', 'pipe', 'pipe'],
        },
      );
      let said = '';
      for (const stream of [run.stdout, run.stderr]) {
        stream.on('data', (chunk: Buffer) => (said += chunk.toString()));
      }
      let timer: NodeJS.Timeout | undefined;
      try {
        // `close` comes when nobody holds the run's output any more.
        const code = await Promise.race([
          once(run, 'close').then(([status]) => status as number | null),
          new Promise((resolve) => {
            timer = setTimeout(resolve, LIMIT_MS, `no end within ${String(LIMIT_MS)} ms`);
          }),
        ]);
        expect(said).toContain('no working Chrome at /nonexistent/chrome');
        expect(code, said).toBe(1);
      } finally {
        clearTimeout(timer);
        try {
          if (run.pid !== undefined) {
            process.kill(-run.pid, 'SIGKILL');
          }
        } catch {
          // None of it is left.
        }
        await rm(temporary, { recursive: true, force: true });
      }
    },
    LIMIT_MS + 30_000,
  );
});
