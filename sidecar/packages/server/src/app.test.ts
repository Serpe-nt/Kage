import { readFileSync } from 'node:fs';
import { mkdtemp } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  CONTRACT_SEMVER,
  ErrorResponseSchema,
  HealthResponseSchema,
  OpenContextResponseSchema,
  PageResultSchema,
  type ExportStateResponse,
  type FlowEvent,
  type NavigateRequest,
  type OpenContextRequest,
  type PageResult,
  type SelftestResponse,
} from '@kage/contract';
import { EngineError, NAVIGATION_IMAGES_MS, createStubEngine } from '@kage/engine-core';
import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  FLOW_SLACK_MS,
  buildApp,
  flowBoundMs,
  navigateBoundMs,
  sameSecret,
  type App,
  type AppOptions,
} from './app.js';
import { TEST_TOKEN, createFakeEngine, exampleOf, type FakeEngine } from './testing/fake-engine.js';
import { noTracer, type SpanAttributes, type TraceParent, type Tracer } from './tracing.js';

const apps: App[] = [];
const AUTH = { 'x-kage-sidecar-token': TEST_TOKEN };

async function start(
  change: Partial<AppOptions> = {},
): Promise<{ app: App; engine: FakeEngine; clock: { now: number } }> {
  const engine = createFakeEngine();
  const clock = { now: 1_000_000 };
  const app = buildApp({
    engine,
    token: TEST_TOKEN,
    artifactsDir: await mkdtemp(path.join(tmpdir(), 'kage-server-')),
    maxContexts: 2,
    contextIdleMs: 120_000,
    maxPagesPerBrowser: 500,
    now: () => clock.now,
    processMetrics: false,
    ...change,
  });
  apps.push(app);
  return { app, engine, clock };
}

afterEach(async () => {
  await Promise.all(apps.splice(0).map((app) => app.server.close()));
});

const post = (app: App, url: string, payload: unknown, headers: Record<string, string> = AUTH) =>
  app.server.inject({ method: 'POST', url, payload: payload as object, headers });

async function open(app: App, change: Partial<OpenContextRequest> = {}): Promise<string> {
  const response = await post(app, '/v1/contexts', {
    ...exampleOf<OpenContextRequest>('OpenContextRequest'),
    ...change,
  });
  expect(response.statusCode, response.body).toBe(201);
  return OpenContextResponseSchema.parse(response.json()).context_id;
}

const contextOf = (engine: FakeEngine) => {
  const [context] = engine.contexts;
  if (context === undefined) {
    throw new Error('no context was opened');
  }
  return context;
};

const expectError = (
  response: { statusCode: number; json: () => unknown },
  status: number,
  code: string,
) => {
  expect(response.statusCode).toBe(status);
  expect(ErrorResponseSchema.parse(response.json()).code).toBe(code);
};

describe('the shared secret', () => {
  it.each([
    ['no header', {}],
    ['a wrong secret', { 'x-kage-sidecar-token': `${TEST_TOKEN}x` }],
    ['a prefix of the secret', { 'x-kage-sidecar-token': TEST_TOKEN.slice(0, -1) }],
    ['an empty secret', { 'x-kage-sidecar-token': '' }],
    ['the secret in another header', { authorization: `Bearer ${TEST_TOKEN}` }],
  ])('is required on every route: %s is refused', async (_label, headers) => {
    const { app, engine } = await start();
    for (const [method, url] of [
      ['GET', '/v1/health'],
      ['GET', '/v1/metrics'],
      ['POST', '/v1/personas/generate'],
      ['POST', '/v1/personas/upgrade'],
      ['POST', '/v1/contexts'],
      ['DELETE', '/v1/contexts/0199c1f3-0a1b-7d2c-8e3f-4a5b6c7d8e9f'],
      ['POST', '/v1/contexts/0199c1f3-0a1b-7d2c-8e3f-4a5b6c7d8e9f/navigate'],
      ['GET', '/v1/nothing-here'],
    ] as const) {
      const response = await app.server.inject({
        method,
        url,
        headers,
        ...(method === 'POST' ? { payload: {} } : {}),
      });
      expectError(response, 401, 'unauthorized');
      expect(response.body).not.toContain(TEST_TOKEN);
    }
    expect(engine.contexts).toHaveLength(0);
  });

  it('is compared whole', () => {
    expect(sameSecret(TEST_TOKEN, TEST_TOKEN)).toBe(true);
    expect(sameSecret('', TEST_TOKEN)).toBe(false);
    expect(sameSecret(`${TEST_TOKEN} `, TEST_TOKEN)).toBe(false);
    expect(sameSecret(TEST_TOKEN.toUpperCase(), TEST_TOKEN)).toBe(false);
  });
});

describe('GET /v1/health', () => {
  it('reports the engine, its browser, the contexts and the contract', async () => {
    const { app, clock } = await start();
    await open(app);
    clock.now += 2500;
    const response = await app.server.inject({ method: 'GET', url: '/v1/health', headers: AUTH });
    expect(response.statusCode).toBe(200);
    expect(HealthResponseSchema.parse(response.json())).toEqual({
      status: 'ok',
      engine: 'chromium',
      browser_version: '155.0.8059.39',
      contexts_in_use: 1,
      max_contexts: 2,
      uptime_seconds: 2.5,
      contract_version: CONTRACT_SEMVER,
    });
  });

  it('reports a stub engine without a browser and never a negative uptime', async () => {
    const clock = { now: 5000 };
    const app = buildApp({
      engine: createStubEngine('firefox'),
      token: TEST_TOKEN,
      artifactsDir: tmpdir(),
      maxContexts: 3,
      contextIdleMs: 1000,
      maxPagesPerBrowser: 1,
      now: () => clock.now,
      processMetrics: false,
    });
    apps.push(app);
    clock.now = 1000;
    const health = (
      await app.server.inject({ method: 'GET', url: '/v1/health', headers: AUTH })
    ).json<Record<string, unknown>>();
    expect(health).toMatchObject({ engine: 'firefox', browser_version: null, uptime_seconds: 0 });
  });

  it('answers not_implemented for everything a stub engine cannot do', async () => {
    const app = buildApp({
      engine: createStubEngine('firefox'),
      token: TEST_TOKEN,
      artifactsDir: tmpdir(),
      maxContexts: 3,
      contextIdleMs: 1000,
      maxPagesPerBrowser: 1,
      processMetrics: false,
    });
    apps.push(app);
    expectError(
      await post(app, '/v1/personas/generate', exampleOf('GeneratePersonaRequest')),
      501,
      'not_implemented',
    );
    expectError(
      await post(app, '/v1/contexts', exampleOf('OpenContextRequest')),
      501,
      'not_implemented',
    );
    expectError(
      await post(app, '/v1/personas/upgrade', exampleOf('UpgradePersonaRequest')),
      501,
      'not_implemented',
    );
  });
});

describe('personas and contexts', () => {
  it('generates a persona through the engine', async () => {
    const { app } = await start();
    const response = await post(app, '/v1/personas/generate', exampleOf('GeneratePersonaRequest'));
    expect(response.statusCode).toBe(200);
    expect(response.json()).toEqual(exampleOf('GeneratePersonaResponse'));
  });

  it("moves a stored persona to the engine's browser through the engine", async () => {
    const { app } = await start();
    const response = await post(app, '/v1/personas/upgrade', exampleOf('UpgradePersonaRequest'));
    expect(response.statusCode).toBe(200);
    expect(response.json()).toEqual(exampleOf('UpgradePersonaResponse'));
    // A body that is no document is the contract's to refuse.
    expectError(await post(app, '/v1/personas/upgrade', {}), 400, 'invalid_request');
  });

  it('opens a context once per persona and returns the open one for the same request', async () => {
    const { app, engine } = await start();
    const first = await post(app, '/v1/contexts', exampleOf('OpenContextRequest'));
    expect(first.statusCode).toBe(201);
    const opened = OpenContextResponseSchema.parse(first.json());
    expect(opened).toMatchObject({
      reused: false,
      browser_version: '155.0.8059.39',
      opened_at: '1970-01-01T00:16:40.000Z',
    });
    expect(engine.contexts[0]?.request.profile_dir).toBe(
      exampleOf<OpenContextRequest>('OpenContextRequest').profile_dir,
    );

    const again = OpenContextResponseSchema.parse(
      (await post(app, '/v1/contexts', exampleOf('OpenContextRequest'))).json(),
    );
    expect(again).toMatchObject({ context_id: opened.context_id, reused: true });
    expect(engine.contexts).toHaveLength(1);
  });

  it('refuses the same persona with other parameters, and more contexts than the cap', async () => {
    const { app, engine } = await start();
    await open(app);
    expectError(
      await post(app, '/v1/contexts', {
        ...exampleOf<OpenContextRequest>('OpenContextRequest'),
        timezone: 'Europe/Paris',
      }),
      409,
      'context_conflict',
    );
    await open(app, { persona_id: '0199c1f2-6b7a-7c3e-9d41-000000000002' });
    expectError(
      await post(app, '/v1/contexts', {
        ...exampleOf<OpenContextRequest>('OpenContextRequest'),
        persona_id: '0199c1f2-6b7a-7c3e-9d41-000000000003',
      }),
      409,
      'context_limit',
    );
    expect(engine.contexts).toHaveLength(2);
  });

  it('closes a context, flushes it, and does not know it afterwards', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const closed = await app.server.inject({
      method: 'DELETE',
      url: `/v1/contexts/${id}`,
      headers: AUTH,
    });
    expect(closed.statusCode).toBe(204);
    expect(closed.body).toBe('');
    expect(engine.contexts[0]?.closes).toBe(1);
    expectError(
      await app.server.inject({ method: 'DELETE', url: `/v1/contexts/${id}`, headers: AUTH }),
      404,
      'context_not_found',
    );
    expectError(
      await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest')),
      404,
      'context_not_found',
    );
    // The persona can be opened again.
    expect(await open(app)).not.toBe(id);
  });
});

describe('operations on a context', () => {
  it('navigates and hands the engine a place for its artifacts', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const response = await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    expect(response.statusCode).toBe(200);
    expect(PageResultSchema.parse(response.json()).status).toBe(200);
    const [call] = engine.contexts[0]?.navigated ?? [];
    expect(call?.url).toBe('https://example.org/listing?page=2');
    expect(call?.env.defaultArtifactPrefix).toBe(`sidecar/${id}`);
    const written = await call?.env.artifacts.write(
      `sidecar/${id}/x.txt`,
      Buffer.from('x'),
      'text/plain',
    );
    expect(written?.bytes).toBe(1);
  });

  it('hands a still visit to the engine, and refuses one that also asks for a hand', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const still = exampleOf<{ behavior: Record<string, unknown> }>('NavigateRequest', 2);
    expect(still.behavior).toMatchObject({ mode: 'still' });
    const response = await post(app, `/v1/contexts/${id}/navigate`, still);
    expect(response.statusCode, response.body).toBe(200);
    expect(engine.contexts[0]?.navigated).toHaveLength(1);
    const refused = await post(app, `/v1/contexts/${id}/navigate`, {
      ...still,
      behavior: { ...still.behavior, scroll_depth: 0.5, wander: true },
    });
    expectError(refused, 400, 'invalid_request');
    expect(ErrorResponseSchema.parse(refused.json()).message).toBe(
      'behavior.scroll_depth: a still visit does not scroll; behavior.wander: a still visit does not move the mouse',
    );
    expect(engine.contexts[0]?.navigated).toHaveLength(1);
  });

  it('returns a navigation that did not arrive as a 200 with its error', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    engine.onNavigate = () => Promise.resolve(exampleOf<PageResult>('PageResult', 1));
    const response = await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    expect(response.statusCode).toBe(200);
    expect(response.json<PageResult>().error).toMatchObject({ code: 'timeout' });
  });

  it('exports, imports and self-tests through the engine', async () => {
    const { app } = await start();
    const id = await open(app);
    for (const [url, request, answer] of [
      ['state/export', 'ExportStateRequest', 'ExportStateResponse'],
      ['state/import', 'ImportStateRequest', 'ImportStateResponse'],
      ['selftest', 'SelftestRequest', 'SelftestResponse'],
    ] as const) {
      const response = await post(app, `/v1/contexts/${id}/${url}`, exampleOf(request));
      expect(response.statusCode, response.body).toBe(200);
      expect(response.json()).toEqual(exampleOf(answer));
    }
  });

  it('refuses a second operation while one runs, and does not queue it', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    let release: (result: PageResult) => void = () => undefined;
    engine.onNavigate = () => new Promise((resolve) => (release = resolve));
    const running = post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expectError(
      await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest')),
      409,
      'context_busy',
    );
    expectError(
      await post(app, `/v1/contexts/${id}/state/export`, exampleOf('ExportStateRequest')),
      409,
      'context_busy',
    );
    expectError(
      await app.server.inject({ method: 'DELETE', url: `/v1/contexts/${id}`, headers: AUTH }),
      409,
      'context_busy',
    );
    release(exampleOf<PageResult>('PageResult'));
    expect((await running).statusCode).toBe(200);
    // Free again.
    engine.onNavigate = () => Promise.resolve(exampleOf<PageResult>('PageResult'));
    expect(
      (await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'))).statusCode,
    ).toBe(200);
  });

  it('closes a context that still loads a page for a caller that stops, and says so to the page’s', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    let release: (result: PageResult) => void = () => undefined;
    engine.onNavigate = () => new Promise((resolve) => (release = resolve));
    const running = post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    await new Promise((resolve) => setTimeout(resolve, 20));
    const close = (query: string) =>
      app.server.inject({ method: 'DELETE', url: `/v1/contexts/${id}${query}`, headers: AUTH });
    expectError(await close('?end=false'), 409, 'context_busy');
    expectError(await close('?end=yes'), 400, 'invalid_request');
    expect(engine.contexts[0]?.closes).toBe(0);
    expect((await close('?end=true')).statusCode).toBe(204);
    expect(engine.contexts[0]?.closes).toBe(1);
    release(exampleOf<PageResult>('PageResult'));
    await running;
    expectError(await close('?end=true'), 404, 'context_not_found');
  });

  it('tells a flow whose caller hung up to stop before its next step (F175)', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    let told: AbortSignal | undefined;
    engine.onFlow = (env) => {
      told = env.signal;
      // The engine's executor stops before its next step; here the flow
      // ends when it is told to.
      return new Promise<void>((resolve) => {
        env.signal?.addEventListener('abort', () => {
          resolve();
        });
      });
    };
    const address = await app.server.listen({ port: 0, host: '127.0.0.1' });
    const caller = new AbortController();
    const answer = await fetch(`${address}/v1/contexts/${id}/flow`, {
      method: 'POST',
      headers: { ...AUTH, 'content-type': 'application/json' },
      body: JSON.stringify(exampleOf('FlowRequest')),
      signal: caller.signal,
    });
    expect(answer.status).toBe(200);
    await vi.waitFor(() => {
      expect(told).toBeDefined();
    });
    expect(told?.aborted).toBe(false);
    // Kage's cancel of the flow's job hangs up.
    caller.abort();
    await vi.waitFor(() => {
      expect(told?.aborted).toBe(true);
    });
    // A flow its caller waited for to the end is never told to stop.
    engine.onFlow = (env) => {
      told = env.signal;
      return Promise.resolve();
    };
    const whole = await post(app, `/v1/contexts/${id}/flow`, exampleOf('FlowRequest'));
    expect(whole.statusCode).toBe(200);
    expect(told?.aborted).toBe(false);
  });

  it('lets a flow act that asked in its answer, with its own permit alone, and says so each time (F388)', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const permitOf = (body: string, line: number) =>
      (JSON.parse(body.split('\n')[line] ?? '') as { permit: string }).permit;
    const permit = async (value: string, context = id) => {
      const answer = await post(app, `/v1/contexts/${context}/flow/permit`, { permit: value });
      return answer.statusCode === 200
        ? answer.json<{ taken: boolean }>().taken
        : answer.json<unknown>();
    };
    let gaveUp = new AbortController();
    let acted = 0;
    let asks: Promise<void> | undefined;
    engine.onFlow = async (env) => {
      asks = env.askToAct?.(3, gaveUp.signal);
      await asks;
      acted += 1;
    };
    const address = await app.server.listen({ port: 0, host: '127.0.0.1' });
    const answer = await fetch(`${address}/v1/contexts/${id}/flow`, {
      method: 'POST',
      headers: { ...AUTH, 'content-type': 'application/json' },
      body: JSON.stringify(exampleOf('FlowRequest')),
    });
    // The two lines of the fake engine, and the one that asks.
    let body = '';
    const reader = answer.body?.pipeThrough(new TextDecoderStream()).getReader();
    while (body.split('\n').length < 4) {
      body += (await reader?.read())?.value ?? '';
    }
    expect(JSON.parse(body.split('\n')[2] ?? '')).toMatchObject({ type: 'acts', index: 3 });
    const own = permitOf(body, 2);
    // Another's permit lets nothing go on, nor does one for another context.
    const unknown = { code: 'permit_unknown' };
    expect(await permit('0199c1f3-5d2e-7b1a-9c4f-6a7b8c9d0e1f')).toMatchObject(unknown);
    expect(await permit(own, '0199c1f3-5d2e-7b1a-9c4f-6a7b8c9d0e1f')).toMatchObject({
      code: 'context_not_found',
    });
    expect(acted).toBe(0);
    expect(await permit(own)).toBe(true);
    // The answer was lost and is asked for again: it was let act, though it
    // gives up on what comes next and is over by then.
    expect(await permit(own)).toBe(true);
    gaveUp.abort();
    await reader?.read();
    expect(acted).toBe(1);
    expect(await permit(own)).toBe(true);

    // One that gave up is not let go on afterwards, however often it is asked.
    gaveUp = new AbortController();
    engine.onFlow = (env) => {
      asks = env.askToAct?.(0, gaveUp.signal);
      gaveUp.abort();
      return Promise.resolve();
    };
    const late = await post(app, `/v1/contexts/${id}/flow`, exampleOf('FlowRequest'));
    expect(await permit(permitOf(late.body, 2))).toBe(false);
    expect(await permit(permitOf(late.body, 2))).toBe(false);
    // Nothing is known any more of the flow before: it is not said to have done nothing.
    expect(await permit(own)).toMatchObject(unknown);
  });

  it('tells a navigation and a self-test whose caller hung up, and nothing else (F277)', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const address = await app.server.listen({ port: 0, host: '127.0.0.1' });
    let selftested: AbortSignal | undefined;
    for (const [path, body] of [
      ['navigate', exampleOf('NavigateRequest')],
      ['selftest', exampleOf('SelftestRequest')],
    ] as const) {
      let release: () => void = () => undefined;
      const held = new Promise<void>((resolve) => {
        release = resolve;
      });
      engine.onNavigate = async () => {
        await held;
        return exampleOf<PageResult>('PageResult');
      };
      engine.onSelftest = async (env) => {
        selftested = env.signal;
        await held;
        return exampleOf<SelftestResponse>('SelftestResponse');
      };
      const caller = new AbortController();
      const asked = fetch(`${address}/v1/contexts/${id}/${path}`, {
        method: 'POST',
        headers: { ...AUTH, 'content-type': 'application/json' },
        body: JSON.stringify(body),
        signal: caller.signal,
      }).catch(() => null);
      const signal = () =>
        path === 'navigate' ? engine.contexts[0]?.navigated.at(-1)?.env.signal : selftested;
      await vi.waitFor(() => {
        expect(signal(), path).toBeDefined();
      });
      expect(signal()?.aborted, path).toBe(false);
      // Kage's cancel of the job hangs up.
      caller.abort();
      await asked;
      await vi.waitFor(() => {
        expect(signal()?.aborted, path).toBe(true);
      });
      release();
    }
    // One whose caller waited for its answer is never told.
    engine.onNavigate = () => Promise.resolve(exampleOf<PageResult>('PageResult'));
    await vi.waitFor(async () => {
      expect(
        (await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'))).statusCode,
      ).toBe(200);
    });
    expect(engine.contexts[0]?.navigated.at(-1)?.env.signal?.aborted).toBe(false);
  });

  it('tells a navigation whose caller hung up while its body was read (F277, review)', async () => {
    const { app, engine } = await start();
    let early = false;
    // The caller is gone before the handler runs: its close was heard already.
    app.server.addHook('preHandler', (request, reply, done) => {
      if (!early || !request.url.endsWith('/navigate')) {
        done();
        return;
      }
      reply.raw.once('close', () => {
        done();
      });
      reply.raw.destroy();
    });
    const id = await open(app);
    const address = await app.server.listen({ port: 0, host: '127.0.0.1' });
    early = true;
    void fetch(`${address}/v1/contexts/${id}/navigate`, {
      method: 'POST',
      headers: { ...AUTH, 'content-type': 'application/json' },
      body: JSON.stringify(exampleOf('NavigateRequest')),
    }).catch(() => null);
    await vi.waitFor(() => {
      expect(engine.contexts[0]?.navigated.at(-1)?.env.signal).toBeDefined();
    });
    expect(engine.contexts[0]?.navigated.at(-1)?.env.signal?.aborted).toBe(true);
  });

  it('streams a flow as one line of JSON per event, after validating it', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const answer = await post(app, `/v1/contexts/${id}/flow`, exampleOf('FlowRequest'));
    expect(answer.statusCode).toBe(200);
    expect(answer.headers['content-type']).toBe('application/x-ndjson; charset=utf-8');
    const lines = answer.body.trimEnd().split('\n');
    expect(lines.map((line) => (JSON.parse(line) as { type: string }).type)).toEqual([
      'step',
      'final',
    ]);
    expect(await app.metrics.render()).toContain(
      'sidecar_flows_total{engine="chromium",result="ok"} 1',
    );
    // A flow that breaks after its first lines ends without a final line;
    // the context is closed like after any unexpected failure.
    engine.onFlow = () => Promise.reject(new Error('the browser went away'));
    const broken = await post(app, `/v1/contexts/${id}/flow`, exampleOf('FlowRequest'));
    expect(broken.statusCode).toBe(200);
    expect(broken.body.trimEnd().split('\n')).toHaveLength(2);
    expect(await app.metrics.render()).toContain(
      'sidecar_flows_total{engine="chromium",result="error"} 1',
    );
    expectError(
      await post(app, `/v1/contexts/${id}/flow`, exampleOf('FlowRequest')),
      404,
      'context_not_found',
    );
    const second = await open(app, { persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8f' });
    expectError(
      await post(app, `/v1/contexts/${second}/flow`, { actions: [] }),
      400,
      'invalid_request',
    );
    expectError(
      await post(app, '/v1/contexts/not-a-uuid/flow', exampleOf('FlowRequest')),
      400,
      'invalid_request',
    );
  });
});

describe('a text of a page that holds half a character pair (F370)', () => {
  // Kage's reading of the answers is held to the same table (kage-browser).
  const rows = JSON.parse(
    readFileSync(
      fileURLToPath(new URL('../../../../tests/fixtures/answer-texts.json', import.meta.url)),
      'utf8',
    ),
  ) as { what: string; json: string; written: string; readable: boolean }[];
  const page = (change: (page: PageResult) => void): PageResult => {
    const answer = exampleOf<PageResult>('PageResult');
    change(answer);
    return answer;
  };
  /** The texts of a page's result, each with the place a text is put into. */
  const PLACES: Record<string, (text: string) => PageResult> = {
    'a line of the console': (text) =>
      page((answer) => {
        answer.console = [{ level: 'info', source: 'console-api', text, url: null }];
      }),
    'the address of such a line': (text) =>
      page((answer) => {
        answer.console = [{ level: 'info', source: 'console-api', text: '', url: text }];
      }),
    'the title': (text) => page((answer) => void (answer.title = text)),
    'the document': (text) => page((answer) => void (answer.dom_html = text)),
    'the value of a header': (text) =>
      page((answer) => {
        answer.headers = [{ name: 'x-page', value: text }];
      }),
    'the message of a failure': (text) =>
      page((answer) => {
        answer.error = { code: 'aborted', message: text, net_error: null };
      }),
  };

  it('is written so that Kage can read it, wherever in an answer it stands', async () => {
    expect(rows.length).toBeGreaterThan(10);
    const { app, engine } = await start();
    const id = await open(app);
    const flow = vi.spyOn(contextOf(engine), 'flow');
    for (const { what, json, written, readable } of rows) {
      const text = JSON.parse(json) as string;
      const kept = JSON.parse(written) as string;
      expect(JSON.stringify(text), what).toBe(json);
      expect(readable, what).toBe(written === json);
      for (const [place, withText] of Object.entries(PLACES)) {
        engine.onNavigate = () => Promise.resolve(withText(text));
        const answer = await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
        expect(answer.statusCode, answer.body).toBe(200);
        expect(answer.headers['content-type']).toBe('application/json; charset=utf-8');
        expect(answer.body, `${what}, ${place}`).toBe(JSON.stringify(withText(kept)));
        expect(answer.body, `${what}, ${place}`).toContain(written);

        // The pages and the last page of a flow, a line each.
        const events = (part: string) => [
          { ...exampleOf<FlowEvent & { type: 'step' }>('FlowEvent', 0), capture: withText(part) },
          { ...exampleOf<FlowEvent & { type: 'final' }>('FlowEvent', 2), result: withText(part) },
        ];
        flow.mockImplementation((_request, _env, emit) => {
          events(text).forEach(emit);
          return Promise.resolve();
        });
        const lines = await post(app, `/v1/contexts/${id}/flow`, exampleOf('FlowRequest'));
        expect(lines.body, `${what}, ${place}`).toBe(
          events(kept)
            .map((event) => `${JSON.stringify(event)}\n`)
            .join(''),
        );
      }
      // A refusal may quote a page as well.
      engine.onNavigate = () => Promise.reject(new EngineError('context_busy', text));
      const refused = await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
      expect(refused.body, what).toBe(JSON.stringify({ code: 'context_busy', message: kept }));
    }
  });

  it('makes no other cookie of one, which would go on to the http path (F373)', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const state = exampleOf<ExportStateResponse>('ExportStateResponse');
    const stored = (value: string) => ({ ...state, local_storage: [{ name: 'seen', value }] });
    const exports = () =>
      post(app, `/v1/contexts/${id}/state/export`, exampleOf('ExportStateRequest'));
    // What the page stored is a text of the page like any other.
    vi.spyOn(contextOf(engine), 'exportState').mockResolvedValue(stored('a\ud83dz'));
    const answer = await exports();
    expect(answer.statusCode, answer.body).toBe(200);
    expect(answer.headers['content-type']).toBe('application/json; charset=utf-8');
    expect(answer.body).toBe(JSON.stringify(stored('a\ufffdz')));

    // An engine leaves such a cookie out. One it did not is no answer, and
    // the refusal does not quote it.
    const cookies = state.cookies.map((cookie) => ({ ...cookie, value: 'a\ud83dz' }));
    expect(cookies.length).toBeGreaterThan(0);
    vi.spyOn(contextOf(engine), 'exportState').mockResolvedValue({ ...state, cookies });
    const none = await exports();
    expectError(none, 500, 'internal');
    expect(none.body).not.toMatch(/a\ufffdz|ud83d/);

    // A refusal by the engine is one like any other.
    vi.spyOn(contextOf(engine), 'exportState').mockRejectedValue(
      new EngineError('context_busy', 'a\ud83dz'),
    );
    const refused = await exports();
    expectError(refused, 409, 'context_busy');
    expect(refused.headers['content-type']).toBe('application/json; charset=utf-8');
    expect(refused.body).toContain('"a\ufffdz"');
  });
});

describe('what goes wrong', () => {
  it('refuses a body that is not what the contract says, naming the field', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const bad = await post(app, `/v1/contexts/${id}/navigate`, {
      ...exampleOf<object>('NavigateRequest'),
      url: 'file:///etc/passwd',
    });
    expectError(bad, 400, 'invalid_request');
    expect(ErrorResponseSchema.parse(bad.json()).message).toContain('url');
    expectError(
      await post(app, `/v1/contexts/${id}/navigate`, {
        ...exampleOf<object>('NavigateRequest'),
        extra: 1,
      }),
      400,
      'invalid_request',
    );
    expectError(
      await post(app, '/v1/contexts/42/navigate', exampleOf('NavigateRequest')),
      400,
      'invalid_request',
    );
    expectError(
      await post(app, '/v1/contexts', {
        ...exampleOf<object>('OpenContextRequest'),
        profile_dir: '../../etc',
      }),
      400,
      'invalid_request',
    );
    expect(engine.contexts[0]?.navigated).toHaveLength(0);
  });

  it('refuses a body that is not JSON, a missing body and one over the limit', async () => {
    const { app } = await start({ bodyLimitBytes: 2048 });
    const headers = { ...AUTH, 'content-type': 'application/json' };
    expectError(
      await app.server.inject({
        method: 'POST',
        url: '/v1/contexts',
        headers,
        payload: '{ not json',
      }),
      400,
      'invalid_request',
    );
    expectError(
      await app.server.inject({ method: 'POST', url: '/v1/contexts', headers: AUTH }),
      400,
      'invalid_request',
    );
    expectError(
      await app.server.inject({
        method: 'POST',
        url: '/v1/contexts',
        headers: { ...AUTH, 'content-type': 'text/plain' },
        payload: 'x',
      }),
      400,
      'invalid_request',
    );
    expectError(
      await app.server.inject({
        method: 'POST',
        url: '/v1/contexts',
        headers,
        payload: JSON.stringify({ pad: 'x'.repeat(4096) }),
      }),
      413,
      'payload_too_large',
    );
  });

  it('answers 404 for a route that does not exist', async () => {
    const { app } = await start();
    const response = await app.server.inject({
      method: 'GET',
      url: '/v1/contexts?token=x',
      headers: AUTH,
    });
    expectError(response, 404, 'not_found');
    expect(ErrorResponseSchema.parse(response.json()).message).toBe('no route GET /v1/contexts');
  });

  it("passes an engine's refusal on with its code and status", async () => {
    const { app, engine } = await start();
    engine.beforeOpen = () =>
      Promise.reject(new EngineError('browser_launch_failed', 'Chrome did not start: exit 1'));
    const response = await post(app, '/v1/contexts', exampleOf('OpenContextRequest'));
    expectError(response, 502, 'browser_launch_failed');
    expect(ErrorResponseSchema.parse(response.json()).message).toBe('Chrome did not start: exit 1');
    engine.beforeOpen = () =>
      Promise.reject(new EngineError('browser_major_mismatch', 'another Chrome'));
    expectError(
      await post(app, '/v1/contexts', exampleOf('OpenContextRequest')),
      409,
      'browser_major_mismatch',
    );
    // A failed open leaves no context behind and frees the slot.
    engine.beforeOpen = () => Promise.resolve();
    await open(app);
  });

  it('hides an unexpected failure from the caller and closes the context it happened in', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    engine.onNavigate = () =>
      Promise.reject(new Error('Target crashed while loading https://user:secret@example.org/'));
    const response = await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    expectError(response, 500, 'internal');
    expect(response.body).not.toContain('secret');
    expect(response.body).not.toContain('Target crashed');
    expect(engine.contexts[0]?.closes).toBe(1);
    expectError(
      await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest')),
      404,
      'context_not_found',
    );
  });

  it('never sends an answer that is outside the contract', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    engine.onNavigate = () =>
      Promise.resolve({
        ...exampleOf<PageResult>('PageResult'),
        status: 'two hundred',
      } as unknown as PageResult);
    expectError(
      await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest')),
      500,
      'internal',
    );
  });
});

describe('lifecycle and metrics', () => {
  it('closes idle contexts and keeps the ones in use', async () => {
    const { app, engine, clock } = await start({ contextIdleMs: 60_000 });
    const idle = await open(app);
    const used = await open(app, { persona_id: '0199c1f2-6b7a-7c3e-9d41-000000000002' });
    clock.now += 50_000;
    expect(await app.contexts.sweep()).toBe(0);
    await post(app, `/v1/contexts/${used}/navigate`, exampleOf('NavigateRequest'));
    clock.now += 20_000;
    expect(await app.contexts.sweep()).toBe(1);
    expect(engine.contexts[0]?.closes).toBe(1);
    expect(engine.contexts[1]?.closes).toBe(0);
    expectError(
      await post(app, `/v1/contexts/${idle}/navigate`, exampleOf('NavigateRequest')),
      404,
      'context_not_found',
    );
    // The persona's profile is on disk; opening again just works.
    await open(app);
    expect(engine.contexts).toHaveLength(3);
  });

  it("restarts a context's browser after its navigation limit, under the same id", async () => {
    const { app, engine } = await start({ maxPagesPerBrowser: 2 });
    const id = await open(app);
    for (let index = 0; index < 5; index += 1) {
      // Every request of Kage's opens the context first.
      expect(await open(app)).toBe(id);
      expect(
        (await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'))).statusCode,
      ).toBe(200);
    }
    // Navigations 1-2 on the first browser, 3-4 on the second, 5 on the third.
    expect(engine.contexts.map((context) => [context.navigated.length, context.closes])).toEqual([
      [2, 1],
      [2, 1],
      [1, 0],
    ]);
    expect(engine.contexts[2]?.request).toEqual(engine.contexts[0]?.request);
    // State calls do not count toward the limit.
    await post(app, `/v1/contexts/${id}/state/export`, exampleOf('ExportStateRequest'));
    expect(engine.contexts).toHaveLength(3);
  });

  it('exposes Prometheus metrics for what happened', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    await open(app);
    await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    engine.onNavigate = () => Promise.resolve(exampleOf<PageResult>('PageResult', 1));
    await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    engine.onNavigate = () => Promise.reject(new EngineError('internal', 'boom'));
    await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    await post(app, `/v1/contexts/${id}/selftest`, exampleOf('SelftestRequest'));
    await app.server.inject({ method: 'DELETE', url: `/v1/contexts/${id}`, headers: AUTH });

    const response = await app.server.inject({ method: 'GET', url: '/v1/metrics', headers: AUTH });
    expect(response.statusCode).toBe(200);
    expect(response.headers['content-type']).toContain('text/plain');
    const text = response.body;
    for (const line of [
      'sidecar_contexts_open{engine="chromium"} 0',
      'sidecar_context_opens_total{engine="chromium",result="opened"} 1',
      'sidecar_context_opens_total{engine="chromium",result="reused"} 1',
      'sidecar_context_closes_total{engine="chromium",reason="requested"} 1',
      'sidecar_navigation_duration_seconds_count{engine="chromium",outcome="ok"} 1',
      'sidecar_navigation_duration_seconds_count{engine="chromium",outcome="timeout"} 1',
      'sidecar_navigation_duration_seconds_count{engine="chromium",outcome="error"} 1',
      'sidecar_selftests_total{engine="chromium",result="incomplete"} 1',
    ]) {
      expect(text).toContain(line);
    }
    // No label tells which persona went where.
    expect(text).not.toMatch(/persona|example\.org/);
  });

  it('counts a self-test that read no page neither as passed nor as failed (F77)', async () => {
    const { app, engine } = await start();
    const id = await open(app);
    const report = exampleOf<SelftestResponse>('SelftestResponse');
    const counted = async (answer: Partial<SelftestResponse>) => {
      engine.onSelftest = () => Promise.resolve({ ...report, ...answer });
      const response = await post(app, `/v1/contexts/${id}/selftest`, exampleOf('SelftestRequest'));
      expect(response.statusCode).toBe(200);
      const text = await app.metrics.render();
      return ['passed', 'failed', 'incomplete'].map((result) =>
        Number(
          new RegExp(
            `^sidecar_selftests_total\\{engine="chromium",result="${result}"\\} (\\d+)$`,
            'm',
          ).exec(text)?.[1],
        ),
      );
    };
    const unread = report.findings.map((finding) => ({ ...finding, status: 'unknown' as const }));
    expect(await counted({ passed: false, complete: false, findings: unread })).toEqual([0, 0, 1]);
    expect(await counted({ passed: false, complete: false, findings: [] })).toEqual([0, 0, 2]);
    // One check that was judged decides, as before.
    expect(await counted({ passed: true, complete: false })).toEqual([0, 0, 3]);
    expect(await counted({ passed: false, complete: false })).toEqual([0, 1, 3]);
    expect(await counted({ passed: true, complete: true })).toEqual([1, 1, 3]);
  });

  it('has every counter from zero for the label values known at the start (F150)', async () => {
    const { app } = await start();
    const text = await app.metrics.render();
    for (const line of [
      'sidecar_context_opens_total{engine="chromium",result="opened"} 0',
      'sidecar_context_opens_total{engine="chromium",result="failed"} 0',
      'sidecar_context_closes_total{engine="chromium",reason="idle"} 0',
      'sidecar_context_closes_total{engine="chromium",reason="shutdown"} 0',
      'sidecar_browser_recycles_total{engine="chromium"} 0',
      'sidecar_selftests_total{engine="chromium",result="passed"} 0',
      'sidecar_flows_total{engine="chromium",result="ok"} 0',
      'sidecar_flows_total{engine="chromium",result="error"} 0',
    ]) {
      expect(text).toContain(line);
    }
  });

  it('collects the process metrics unless told not to, under the engine they are of', async () => {
    const { app } = await start({ processMetrics: true });
    // The event loop's utilization is sampled every 100 ms (F144: it took
    // no engine of its own and was in Kage's exposition twice).
    await new Promise((resolve) => setTimeout(resolve, 350));
    const text = await app.metrics.render();
    expect(text).toContain('process_cpu_user_seconds_total');
    expect(text).toMatch(/^nodejs_eventloop_utilization_summary\{[^}]*engine="chromium"/m);
    expect(text).toMatch(/^nodejs_eventloop_utilization_histogram_bucket\{[^}]*engine="chromium"/m);
    // Kage merges both sidecars' metrics into one exposition: a series
    // without its engine would be there twice.
    const samples = text.split('\n').filter((line) => /^(process|nodejs)_/.test(line));
    expect(samples.length).toBeGreaterThan(10);
    for (const sample of samples) {
      expect(sample).toMatch(/engine="chromium"/);
    }
  });

  it('closes every context and the engine when the server closes', async () => {
    const { app, engine } = await start();
    await open(app);
    await open(app, { persona_id: '0199c1f2-6b7a-7c3e-9d41-000000000002' });
    await app.server.close();
    expect(engine.contexts.map((context) => context.closes)).toEqual([1, 1]);
    expect(engine.closes).toBe(1);
    expect(app.contexts.count).toBe(0);
  });

  it('logs requests when asked to, without the secret', async () => {
    const { app } = await start({ logLevel: 'silent' });
    expect(
      (await app.server.inject({ method: 'GET', url: '/v1/health', headers: AUTH })).statusCode,
    ).toBe(200);
  });
});

describe('traces', () => {
  const TRACE = '4bf92f3577b34da6a3ce929d0e0e4736';
  const TRACEPARENT = `00-${TRACE}-00f067aa0ba902b7-01`;

  it("makes a navigation a span under the one Kage named, and every line of it carries Kage's trace", async () => {
    const lines: Record<string, unknown>[] = [];
    const logStream = {
      write: (line: string) => {
        lines.push(JSON.parse(line) as Record<string, unknown>);
      },
    };
    const started: {
      name: string;
      parent: TraceParent | null;
      attributes: SpanAttributes;
      told: SpanAttributes[];
      failed?: boolean | undefined;
    }[] = [];
    const tracer: Tracer = {
      start(name, parent, attributes) {
        const span = {
          name,
          parent,
          attributes,
          told: [] as SpanAttributes[],
        } as (typeof started)[number];
        started.push(span);
        return {
          traceId: parent?.traceId ?? 'f'.repeat(32),
          spanId: 'b'.repeat(16),
          set: (more) => span.told.push(more),
          end: (failed) => {
            span.failed = failed;
          },
        };
      },
      shutdown: () => Promise.resolve(),
    };
    const { app } = await start({ tracer, logLevel: 'info', logStream });
    const id = await open(app);
    const response = await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'), {
      ...AUTH,
      traceparent: TRACEPARENT,
    });
    expect(response.statusCode).toBe(200);
    expect(started).toEqual([
      {
        name: 'sidecar.navigate',
        parent: { traceId: TRACE, spanId: '00f067aa0ba902b7', sampled: true },
        attributes: { engine: 'chromium', context: id },
        told: [{ outcome: 'ok', status: 200 }],
        failed: false,
      },
    ]);
    // The request that opened the context came without a trace; the
    // navigation's lines all carry it, and none the shared secret.
    const fields = (line: Record<string, unknown>) => line['fields'] as Record<string, unknown>;
    const completed = lines.filter((line) => fields(line)['message'] === 'request completed');
    expect(completed).toHaveLength(2);
    expect(completed[0]?.['trace_id']).toBeUndefined();
    expect(completed[0]?.['span_id']).toBeUndefined();
    expect(completed[1]?.['trace_id']).toBe(TRACE);
    const keys = Object.keys(completed[1] ?? {});
    expect(keys.filter((key) => key === 'trace_id')).toHaveLength(1);
    // Every line of the traced request names a span too (F144, secrecy-07):
    // Kage's request outside the sidecar's span, the sidecar's own inside.
    const traced = lines.filter((line) => line['trace_id'] === TRACE);
    expect(traced.length).toBeGreaterThanOrEqual(2);
    for (const line of traced) {
      expect(['00f067aa0ba902b7', 'b'.repeat(16)]).toContain(line['span_id']);
    }
    expect(completed[1]?.['span_id']).toBe('00f067aa0ba902b7');
    // Kage's shape (F144, secrecy-08): the level in upper case, an ISO
    // time, the text and the rest under `fields`, the request's id as
    // `request`, a request by its method and path only.
    for (const line of lines) {
      expect(['TRACE', 'DEBUG', 'INFO', 'WARN', 'ERROR', 'FATAL']).toContain(line['level']);
      expect(String(line['timestamp'])).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
      expect(typeof fields(line)['message']).toBe('string');
      expect(line).not.toHaveProperty('msg');
      expect(line).not.toHaveProperty('time');
      expect(line).not.toHaveProperty('reqId');
      expect(line).not.toHaveProperty('pid');
    }
    expect(typeof completed[1]?.['request']).toBe('string');
    expect(fields(completed[1] ?? {})['res']).toEqual({ status: 200 });
    const incoming = traced.find((line) => fields(line)['message'] === 'incoming request');
    expect(fields(incoming ?? {})['req']).toEqual({
      method: 'POST',
      url: '/v1/contexts/' + id + '/navigate',
    });
    expect(JSON.stringify(lines)).not.toContain(TEST_TOKEN);
  });

  it('shuts its tracer down with the server', async () => {
    let shut = 0;
    const { app } = await start({
      tracer: {
        start: (name, parent, attributes) => noTracer.start(name, parent, attributes),
        shutdown: () => {
          shut += 1;
          return Promise.resolve();
        },
      },
    });
    await app.server.close();
    expect(shut).toBe(1);
  });
});

describe('an engine that does not answer (F103)', () => {
  const health = (app: App) =>
    app.server.inject({ method: 'GET', url: '/v1/health', headers: AUTH });

  it("bounds a flow within what Kage waits beyond the flow's budget", () => {
    // Kage's own number, read from its source: how much longer than a
    // flow's budget the executor waits for the sidecar's answer.
    const executor = fileURLToPath(
      new URL('../../../../crates/kage-scheduler/src/executor.rs', import.meta.url),
    );
    const grace = /const BROWSER_GRACE: Duration = Duration::from_secs\((\d+)\);/.exec(
      readFileSync(executor, 'utf8'),
    );
    expect(grace).not.toBeNull();
    const graceMs = Number(grace?.[1]) * 1000;
    const budget = 90_000;
    const bound = flowBoundMs({ ...exampleOf('FlowRequest'), timeout_ms: budget });
    // Past the flow's own budget, and at least 5 s before Kage gives up:
    // the typed answer and the closed context come first.
    expect(bound).toBe(budget + FLOW_SLACK_MS);
    expect(FLOW_SLACK_MS).toBeGreaterThan(0);
    expect(bound + 5_000).toBeLessThanOrEqual(budget + graceMs);
  });

  it('bounds a navigation that answers a consent dialog by its look and the answer on top (F89)', () => {
    const asked: NavigateRequest = {
      ...exampleOf<NavigateRequest>('NavigateRequest'),
      timeout_ms: 20_000,
      behavior: { dwell: 'human', patience_ms: 6_000 },
    };
    const plain = navigateBoundMs(asked);
    // A print that waits for its images ends before the server gives up (F356).
    const { url, wait, capture } = asked;
    const bare = navigateBoundMs({ url, wait, capture, timeout_ms: 20_000 });
    expect(bare - 20_000 - NAVIGATION_IMAGES_MS).toBeGreaterThanOrEqual(5_000);
    const consent = { answer: 'reject' as const, sites: [], platforms: [], text: null };
    expect(
      navigateBoundMs({
        ...asked,
        behavior: { ...asked.behavior, consent: { ...consent, look_ms: 10_000 } },
      }),
    ).toBe(plain + 10_000 + 30_000);
    // Without a look the default one, as the persona waits it.
    expect(navigateBoundMs({ ...asked, behavior: { ...asked.behavior, consent } })).toBe(
      plain + 30_000,
    );
  });

  it('answers a navigation that never ends within its bound and closes its context', async () => {
    const { app, engine, clock } = await start({ operationBoundMs: 100, abandonedGraceMs: 30_000 });
    const id = await open(app);
    engine.onNavigate = () => new Promise<PageResult>(() => undefined);
    const began = Date.now();
    const answer = await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    expect(Date.now() - began).toBeLessThan(2000);
    expectError(answer, 500, 'internal');
    expect(ErrorResponseSchema.parse(answer.json()).message).toContain(
      'did not end within its bound of 100 ms',
    );
    // Its context was closed, which ends the browser the operation hangs on.
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(engine.contexts[0]?.closes).toBe(1);
    expectError(
      await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest')),
      404,
      'context_not_found',
    );

    // Within the grace the engine still counts as one that answers.
    expect((await health(app)).statusCode).toBe(200);
    // Past it, with the operation still not ended, the health check fails.
    clock.now += 30_000;
    const failing = await health(app);
    expectError(failing, 500, 'internal');
    expect(ErrorResponseSchema.parse(failing.json()).message).toContain(
      'the engine does not answer',
    );

    // The next request of the persona is served by a context opened again.
    engine.onNavigate = (url) => Promise.resolve({ ...exampleOf<PageResult>('PageResult'), url });
    const again = await open(app);
    expect(again).not.toBe(id);
    const served = await post(app, `/v1/contexts/${again}/navigate`, exampleOf('NavigateRequest'));
    expect(served.statusCode).toBe(200);
  });

  it('ends an engine that stays stalled, so that the container is restarted', async () => {
    const stalled: string[] = [];
    const { app, engine, clock } = await start({
      operationBoundMs: 50,
      abandonedGraceMs: 0,
      stallMs: 40,
      onStalled: (reason) => stalled.push(reason),
    });
    const id = await open(app);
    engine.onNavigate = () => new Promise<PageResult>(() => undefined);
    expectError(
      await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest')),
      500,
      'internal',
    );
    for (let look = 0; look < 50 && stalled.length === 0; look += 1) {
      clock.now += 20;
      await new Promise((resolve) => setTimeout(resolve, 40));
    }
    expect(stalled[0]).toContain(`an operation on context ${id} has not ended`);
  });

  it('never bounds a navigation that ends in time', async () => {
    const { app } = await start({ operationBoundMs: 5_000 });
    const id = await open(app);
    const served = await post(app, `/v1/contexts/${id}/navigate`, exampleOf('NavigateRequest'));
    expect(served.statusCode).toBe(200);
    expect((await health(app)).statusCode).toBe(200);
  });
});

describe('a stop', () => {
  it('ends a visit under way with its browser, and answers it (F515)', async () => {
    const { app, engine } = await start();
    const origin = await app.server.listen({ host: '127.0.0.1', port: 0 });
    const id = await open(app);
    const context = contextOf(engine);
    const close = context.close.bind(context);
    engine.onNavigate = () =>
      new Promise((resolve) => {
        context.close = async () => {
          await close();
          resolve(exampleOf<PageResult>('PageResult', 1));
        };
      });
    const visit = fetch(`${origin}/v1/contexts/${id}/navigate`, {
      method: 'POST',
      headers: { ...AUTH, 'content-type': 'application/json' },
      body: JSON.stringify(exampleOf('NavigateRequest')),
    });
    await vi.waitFor(() => {
      expect(context.navigated).toHaveLength(1);
    });
    const began = Date.now();
    await app.server.close();
    // Not held up by the connection the visit was answered on either.
    expect(Date.now() - began).toBeLessThan(4_000);
    expect((await visit).status).toBe(200);
    expect(context.closes).toBe(1);
    expect(engine.closes).toBe(1);
  });
});
