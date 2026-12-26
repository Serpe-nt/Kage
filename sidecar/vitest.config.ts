import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { defineConfig } from 'vitest/config';

/** A file of a workspace package, by its path below `packages/`. */
const source = (relative: string) =>
  fileURLToPath(new URL(`./packages/${relative}`, import.meta.url));

/** The test file of an engine's parity suite: the two take eight tenths of the whole suite's time. */
const PARITY = (engine: string) => `packages/engine-${engine}/src/parity.integration.test.ts`;

/**
 * How many projects an engine's parity suite is split over. Each runs the
 * same file and the tests whose turn it is (`KAGE_PARITY_PART`,
 * engine-core's `testing/parity.ts`), so together they run every test once.
 * CI gives each a job of its own; `scripts/ci-workflow.test.mjs` holds its
 * matrix to this number.
 */
const PARITY_PARTS = 3;

/** Whose print a PDF is, on the real Camoufox: longer than all the other files of `rest` together. */
const PRINT = 'packages/engine-firefox/src/print.integration.test.ts';

/** The sessions on a fake engine, whose waits are real: almost half of what else is in `rest`. */
const SESSION = 'packages/engine-core/src/session.test.ts';

/** Whether this run is one part of the suite (`just test-node-part`), whose coverage is merged later. */
const isPart = process.env['KAGE_TEST_PART'] !== undefined;

export default defineConfig({
  resolve: {
    // Tests run the packages from their sources, whichever package imports
    // them: the engines' integration tests then count toward the coverage
    // of the code they share (engine-core's session, for one), and a test
    // never runs against a build that is older than the source next to it.
    alias: [
      {
        find: /^@kage\/(engine-core|engine-chromium)\/testing$/,
        replacement: source('$1/src/testing/index.ts'),
      },
      {
        find: /^@kage\/(contract|engine-core|engine-chromium|engine-firefox)$/,
        replacement: source('$1/src/index.ts'),
      },
    ],
  },
  test: {
    projects: [
      {
        extends: true,
        test: {
          // Every test file but the four below: a new one is here by itself.
          name: 'rest',
          include: ['packages/*/src/**/*.test.ts'],
          exclude: ['**/node_modules/**', PARITY('chromium'), PARITY('firefox'), PRINT, SESSION],
        },
      },
      { extends: true, test: { name: 'print', include: [PRINT] } },
      { extends: true, test: { name: 'session', include: [SESSION] } },
      ...['firefox', 'chromium'].flatMap((engine) =>
        Array.from({ length: PARITY_PARTS }, (_, index) => ({
          extends: true as const,
          test: {
            name: `parity-${engine}-${String(index + 1)}`,
            include: [PARITY(engine)],
            env: { KAGE_PARITY_PART: `${String(index + 1)}/${String(PARITY_PARTS)}` },
          },
        })),
      ),
    ],
    environment: 'node',
    // Chrome hands a link to an app to `xdg-email` and `xdg-open`. In the
    // tests they start nothing: the engine gives the browser its own PATH.
    env: {
      PATH: [source('engine-core/src/testing/bin'), process.env['PATH'] ?? ''].join(path.delimiter),
    },
    // The integration tests start real browsers, one per context, each on
    // its own virtual display: files run one after another so that a CI
    // runner with two cores is not asked for a dozen browsers at once.
    fileParallelism: false,
    coverage: {
      provider: 'v8',
      // Every source file counts, including files no test imports: an
      // untested module shows up as 0 % instead of being left out.
      include: ['packages/*/src/**/*.ts'],
      exclude: [
        'packages/*/src/**/*.test.ts',
        'packages/*/src/**/*.d.ts',
        // Test support: the fixture site launcher, the test proxy, the
        // parity suite, the capture tool, the fake engine.
        'packages/*/src/testing/**',
        // Process entry points only wire tested modules together.
        'packages/server/src/main.ts',
        'packages/server/src/healthcheck.ts',
        'packages/contract/src/bin.ts',
      ],
      reporter: ['text', 'lcov', 'json-summary'],
      reportsDirectory: 'coverage',
      // Spec §21 asks for at least 80 % line coverage on engine-core. The
      // other packages are held to the same line: the contract, the
      // server, and both engines, whose integration tests run against
      // their real browsers. One part of the suite covers no package by
      // itself: the gates judge the parts together (`just cov-node-merge`).
      thresholds: isPart
        ? {}
        : {
            'packages/engine-core/src/**': { lines: 80 },
            'packages/contract/src/**': { lines: 80 },
            'packages/server/src/**': { lines: 80 },
            'packages/engine-chromium/src/**': { lines: 80 },
            'packages/engine-firefox/src/**': { lines: 80 },
          },
    },
  },
});
