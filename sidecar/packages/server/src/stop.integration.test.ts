/**
 * How a sidecar ends, and that its personas open their browsers again after
 * it (F515): the process as its container starts it, with the real browser
 * of each engine. It is told to stop during a visit, or it, its browser or
 * its whole container is killed. It runs what `just test-node` built.
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdtemp, readFile, readlink, rm, symlink } from 'node:fs/promises';
import { createServer, type AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  ExportStateResponseSchema,
  GeneratePersonaResponseSchema,
  OpenContextResponseSchema,
  PageResultSchema,
  TOKEN_HEADER,
  type GeneratePersonaResponse,
} from '@kage/contract';
import {
  removeTempFolder,
  startFixtureSite,
  startTestProxy,
  type FixtureSite,
  type TestProxy,
} from '@kage/engine-core/testing';
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest';

const MAIN = fileURLToPath(new URL('../dist/main.js', import.meta.url));
const TOKEN = 'stop-token-0123456789abcdef-0123456789';
const PERSONA = '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e';
const LANGUAGES = ['en-US', 'en'];
/** Less than Docker waits by itself: what a stop takes with a visit under way. */
const STOPS_WITHIN_MS = 10_000;

const ENGINES = [
  // What a browser on a computer of another name leaves in its profile.
  { engine: 'chromium', generator: null, lock: 'SingletonLock', elsewhere: '0f1e2d3c4b5a-31' },
  { engine: 'firefox', generator: 'camoufox-js', lock: 'lock', elsewhere: '172.18.0.99:+31' },
] as const;

describe.each(ENGINES)(
  'the $engine sidecar',
  { timeout: 180_000 },
  ({ engine, generator, lock, elsewhere }) => {
    let site: FixtureSite;
    let proxy: TestProxy;
    let root = '';
    let origin = '';
    let sidecar: ChildProcess | null = null;
    let said = '';
    let persona: GeneratePersonaResponse;

    const call = async (method: string, pathname: string, body?: unknown) => {
      const response = await fetch(`${origin}${pathname}`, {
        method,
        headers: {
          [TOKEN_HEADER]: TOKEN,
          ...(body === undefined ? {} : { 'content-type': 'application/json' }),
        },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });
      const text = await response.text();
      return {
        status: response.status,
        text,
        json: text === '' ? null : (JSON.parse(text) as unknown),
      };
    };

    /** Starts the sidecar on the volume of the one before. */
    const start = async () => {
      const taken = createServer().listen(0, '127.0.0.1');
      await once(taken, 'listening');
      const { port } = taken.address() as AddressInfo;
      taken.close();
      await once(taken, 'close');
      origin = `http://127.0.0.1:${String(port)}`;
      const child = spawn(process.execPath, [MAIN], {
        stdio: ['ignore', 'pipe', 'pipe'],
        env: {
          ...process.env,
          ENGINE: engine,
          SIDECAR_TOKEN: TOKEN,
          // The driver says how each browser ended.
          DEBUG: 'pw:browser',
          SIDECAR_HOST: '127.0.0.1',
          SIDECAR_PORT: String(port),
          SIDECAR_PERSONAS_DIR: path.join(root, 'personas'),
          SIDECAR_ARTIFACTS_DIR: path.join(root, 'artifacts'),
        },
      });
      sidecar = child;
      said = '';
      for (const stream of [child.stdout, child.stderr]) {
        stream.on('data', (chunk: Buffer) => (said += chunk.toString()));
      }
      await vi.waitFor(
        async () => {
          expect((await call('GET', '/v1/health')).status).toBe(200);
        },
        { timeout: 60_000, interval: 200 },
      );
      return child;
    };

    const open = async (name: string) => {
      const { status, text, json } = await call('POST', '/v1/contexts', {
        persona_id: PERSONA,
        fingerprint: persona.fingerprint,
        proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
        locale: 'en-US',
        languages: LANGUAGES,
        timezone: 'Europe/Berlin',
        geolocation: null,
        screen: persona.summary.screen,
        profile_dir: `personas/${name}`,
      });
      expect(status, `${text}\n${said}`).toBe(201);
      return OpenContextResponseSchema.parse(json).context_id;
    };

    const visit = (id: string, pathname: string) =>
      call('POST', `/v1/contexts/${id}/navigate`, {
        url: `http://fixture.localhost:${String(site.port)}${pathname}`,
        wait: { until: 'load' },
        capture: { dom: false, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
      });

    /** The persona reads the site's first page; the cookies it sent for it. */
    const read = async (id: string) => {
      await site.reset();
      const { text, json } = await visit(id, '/');
      expect(PageResultSchema.parse(json), text).toMatchObject({ status: 200, error: null });
      const asked = (await site.requests()).find((request) => request.path === '/');
      return asked?.headers.find(([header]) => header.toLowerCase() === 'cookie')?.[1] ?? null;
    };

    const lockOf = (name: string) => path.join(root, 'personas/personas', name, 'user-data', lock);
    /** The process its lock names: `host-pid` of Chrome, `address:+pid` of Firefox. */
    const browserOf = async (name: string) => {
      const pid = Number(/(\d+)$/.exec(await readlink(lockOf(name)))?.[1]);
      expect(pid).toBeGreaterThan(1);
      return pid;
    };
    const ends = (pid: number) =>
      vi.waitFor(
        async () => {
          // A process that ended and is not collected yet has no command line.
          expect(await readFile(`/proc/${String(pid)}/cmdline`, 'utf8').catch(() => '')).toBe('');
        },
        { timeout: 30_000, interval: 50 },
      );

    beforeAll(async () => {
      await access(MAIN);
      site = await startFixtureSite();
      proxy = await startTestProxy({ httpPort: site.port });
      root = await mkdtemp(path.join(tmpdir(), `kage-stop-${engine}-`));
      await start();
      const generated = await call('POST', '/v1/personas/generate', {
        seed: 'cd'.repeat(32),
        claimed_os: 'linux',
        languages: LANGUAGES,
        generator,
        screen: { min_width: 1920, max_width: 1920, min_height: 1080, max_height: 1080 },
      });
      persona = GeneratePersonaResponseSchema.parse(generated.json);
      await kill();
    }, 120_000);

    /** Ends the sidecar as the kernel does, not as a stop does. */
    const kill = async () => {
      const child = sidecar;
      sidecar = null;
      if (child !== null && child.exitCode === null && child.signalCode === null) {
        child.kill('SIGKILL');
        await once(child, 'exit');
      }
    };
    afterEach(kill);
    afterAll(async () => {
      await proxy.stop();
      await site.stop();
      await removeTempFolder(root);
    });

    it.each(['SIGTERM', 'SIGINT', 'SIGHUP'] as const)(
      'told to stop by %s during a visit, ends it and closes the browser, which keeps what the site stored',
      async (signal) => {
        const child = await start();
        const id = await open(signal);
        expect(await read(id)).toBeNull();
        // It stores a cookie and a value right before the stop.
        const stored = await visit(id, '/partition/set');
        expect(PageResultSchema.parse(stored.json)).toMatchObject({ status: 200, error: null });
        const visited = visit(id, '/slow?ms=60000');
        await vi.waitFor(
          async () => {
            expect((await site.requests()).some(({ path: at }) => at.startsWith('/slow'))).toBe(
              true,
            );
          },
          { timeout: 30_000, interval: 50 },
        );
        const began = Date.now();
        // Once it has said its last word.
        const exited = once(child, 'close');
        child.kill(signal);
        expect(await exited, said).toEqual([0, null]);
        expect(Date.now() - began).toBeLessThan(STOPS_WITHIN_MS);
        // The visit was answered, and not as a page that came.
        const { status, json } = await visited;
        expect({
          status,
          came: status === 200 && PageResultSchema.parse(json).error === null,
        }).toEqual({ status: expect.any(Number) as number, came: false });
        // The browser ended by itself: nobody killed it.
        expect(said).toMatch(/<process did exit: exitCode=\d+, signal=null>/);
        expect(said).not.toMatch(/<forcefully close>|<will force kill>/);
        // Firefox leaves its link even then, and goes by a lock of the kernel's.
        if (engine === 'chromium') {
          await expect(readlink(lockOf(signal))).rejects.toMatchObject({ code: 'ENOENT' });
        }
        await start();
        const next = await open(signal);
        expect((await read(next))?.split('; ').sort()).toEqual([
          'kage_partition=first-party',
          'visits=1',
        ]);
        const state = await call('POST', `/v1/contexts/${next}/state/export`, {
          origin: `http://fixture.localhost:${String(site.port)}`,
          include_storage: true,
        });
        expect(ExportStateResponseSchema.parse(state.json).local_storage).toEqual([
          { name: 'kage_partition', value: 'first-party' },
        ]);
      },
    );

    it('closes a browser in the middle of a visit for a Kage that stops, and for no other', async () => {
      await start();
      const id = await open('ended');
      await read(id);
      await visit(id, '/partition/set');
      const browser = await browserOf('ended');
      const visited = visit(id, '/slow?ms=59000');
      await vi.waitFor(
        async () => {
          expect((await site.requests()).some(({ path: at }) => at === '/slow?ms=59000')).toBe(
            true,
          );
        },
        { timeout: 30_000, interval: 50 },
      );
      expect((await call('DELETE', `/v1/contexts/${id}`)).status).toBe(409);
      expect((await call('DELETE', `/v1/contexts/${id}?end=true`)).status, said).toBe(204);
      await ends(browser);
      const { status, json } = await visited;
      expect(status === 200 && PageResultSchema.parse(json).error === null).toBe(false);
      // It closed as one that nobody uses does: what the site stored is there.
      expect((await read(await open('ended')))?.split('; ')).toContain(
        'kage_partition=first-party',
      );
    });

    it('told to stop again while it closes its browser, closes it all the same (F650)', async () => {
      const child = await start();
      await read(await open('again'));
      const exited = once(child, 'close');
      const again = new Promise<void>((resolve) => {
        child.stdout.on('data', () => {
          if (said.includes('shutting down')) {
            resolve();
          }
        });
      });
      child.kill('SIGTERM');
      await again;
      for (const signal of ['SIGTERM', 'SIGINT', 'SIGHUP'] as const) {
        child.kill(signal);
      }
      expect(await exited, said).toEqual([0, null]);
      // They came in time to be ignored.
      expect(said).toContain('already shutting down');
      expect(said).toMatch(/<process did exit: exitCode=\d+, signal=null>/);
      expect(said).not.toMatch(/<forcefully close>|<will force kill>/);
    });

    it.each([
      ['a time', { action: 'wait_for', ms: 60_000, timeout_ms: 60_000 }],
      ['an address', { action: 'wait_for', url: '**/never', timeout_ms: 60_000 }],
    ])('told to stop while a flow waits for %s, answers it and ends (F624)', async (what, wait) => {
      const child = await start();
      const id = await open(what.replace(' ', '-'));
      // Its answer begins with its first step's line: the page has loaded
      // then, and the flow waits on it.
      const answer = await fetch(`${origin}/v1/contexts/${id}/flow`, {
        method: 'POST',
        headers: { [TOKEN_HEADER]: TOKEN, 'content-type': 'application/json' },
        body: JSON.stringify({
          actions: [
            { action: 'goto', url: `http://fixture.localhost:${String(site.port)}/` },
            wait,
          ],
          capture: {
            dom: false,
            raw: false,
            xhr: null,
            console: false,
            screenshot: null,
            pdf: null,
          },
        }),
      });
      expect(answer.status, said).toBe(200);
      const began = Date.now();
      const exited = once(child, 'close');
      child.kill('SIGTERM');
      expect(await exited, said).toEqual([0, null]);
      expect(Date.now() - began).toBeLessThan(STOPS_WITHIN_MS);
      const text = await answer.text();
      const lines = text
        .trim()
        .split('\n')
        .map((line) => JSON.parse(line) as unknown);
      expect(lines, text).toMatchObject([
        { type: 'step', ok: true },
        { type: 'step', ok: false, error: expect.stringMatching(/^browser_ended: /) as string },
        { type: 'final', ok: false },
      ]);
    });

    it('opens a persona whose container was replaced while its browser was open', async () => {
      await start();
      await read(await open('replaced'));
      const browser = await browserOf('replaced');
      // All of a container's processes end at once.
      process.kill(browser, 'SIGKILL');
      await kill();
      await ends(browser);
      // The next container has a name and an address of its own.
      await rm(lockOf('replaced'), { force: true });
      await symlink(elsewhere, lockOf('replaced'));
      await start();
      await read(await open('replaced'));
    });

    it('opens a persona whose browser was killed', async () => {
      await start();
      const id = await open('killed');
      await read(id);
      process.kill(await browserOf('killed'), 'SIGKILL');
      // Kage closes a context whose browser went.
      await call('DELETE', `/v1/contexts/${id}`);
      await read(await open('killed'));
    });

    it('opens a persona whose sidecar was killed', async () => {
      await start();
      await read(await open('orphan'));
      const browser = await browserOf('orphan');
      await kill();
      // It ends by itself, without the sidecar that held its pipe.
      await ends(browser);
      await start();
      await read(await open('orphan'));
    });
  },
);
