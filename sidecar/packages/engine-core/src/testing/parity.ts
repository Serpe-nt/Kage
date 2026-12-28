/**
 * The engine parity suite (spec §21, docs/02-plan.md M5): one set of
 * contract, capture and behavior tests that both engines run, each against
 * its real browser on its own X display, through a local authenticated
 * proxy, against the fixture site. A difference between the engines that is
 * meant to be there is named in {@link ParitySubject}; everything else must
 * come out the same.
 *
 * Nothing here leaves the machine: the test proxy refuses every tunnel.
 */
import dgram from 'node:dgram';
import { appendFileSync, readFileSync } from 'node:fs';
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { networkInterfaces, tmpdir, userInfo } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { inflateSync } from 'node:zlib';

import {
  ExportStateRequestSchema,
  type BehaviorOptions,
  type CaptureOptions,
  type ClaimedOs,
  type ConsentOptions,
  type EngineName,
  type Entry,
  type FlowAction,
  type FlowEvent,
  type FlowRequest,
  type NavigateRequest,
  type OpenContextRequest,
  type PageLink,
  type PageResult,
  type PersonaGenerator,
  type SideEffect,
} from '@kage/contract';
import {
  afterAll,
  beforeAll,
  describe as everyDescribe,
  expect,
  it as everyIt,
  onTestFinished,
  vi,
} from 'vitest';

import { ArtifactWriter } from '../artifacts.js';
import type { InputDevice, KeyEar } from '../behavior/device.js';
import { Human } from '../behavior/human.js';
import { drawThinking, tempo } from '../behavior/pace.js';
import { HUMAN_BOUNDS, motorProfile, type MotorProfile } from '../behavior/profile.js';
import { REPRESS_MS } from '../behavior/typing.js';
import { truncateText } from '../capture.js';
import { allowedCpus } from '../cpus.js';
import {
  silentLog,
  type Engine,
  type EngineContext,
  type EngineOptions,
  type OperationEnv,
} from '../engine.js';
import type { FingerprintDocument } from '../fingerprint.js';
import { SeededRandom } from '../seeded-random.js';
import { judgeProbe, parseProbeReport, type ProbeReport } from '../selftest/probe.js';
import { READ_LIMIT_MS } from '../session.js';
import { OPCODE, X11Connection } from '../x11/connection.js';
import { X11Input } from '../x11/input.js';

import { testsOfPart } from './part.js';
import { startFixtureSite, type FixtureRequest, type FixtureSite } from './fixture-site.js';
import {
  activationReportOf,
  compositionsOf,
  inputReportOf,
  inputStatistics,
  pressesOf,
  touched,
  type LeaveReport,
} from './recorder.js';
import { removeTempFolder } from './temp-folder.js';
import { REFUSED_HOST, startTestProxy, type TestProxy } from './test-proxy.js';

/** The generator a request for a persona of each engine names, as Kage's own does by default. */
const GENERATOR = {
  chromium: null,
  firefox: 'camoufox-js',
} as const satisfies Record<EngineName, PersonaGenerator | null>;

/** An engine as the parity suite runs it, and what is meant to differ. */
export interface ParitySubject {
  readonly name: EngineName;
  /** The system the engine's personas claim in this suite. */
  readonly claimedOs: ClaimedOs;
  /** Major version of the browser the engine drives. */
  readonly browserMajor: number;
  createEngine(options: EngineOptions): Promise<Engine>;
  /** Whether `Shift+Tab` gives a page the keys again that a `Tab` took out of it. */
  readonly tabReturns: boolean;
  /** What a full-page screenshot fires in the page. */
  readonly fullPageSideEffects: readonly SideEffect[];
  /** The media type of a screenshot that was asked for as WebP. */
  readonly webpScreenshot: 'image/webp' | 'image/png';
  /**
   * What the browser tells an untouched page when asked whether sound may
   * start by itself (`navigator.getAutoplayPolicy()`): the answer of that
   * browser as nobody configured it. `null` where the browser has no such call.
   */
  readonly autoplayPolicy: { readonly mediaelement: string; readonly audiocontext: string } | null;
  /**
   * How the browser names a refused tunnel and a proxy that is not there;
   * `null` when it gives no name. `invalidRedirect`: how it names a
   * redirect whose `Location` does not parse where the capture can name no
   * hop of it (Chrome refuses it before its debugger hears the answer);
   * `null` where the capture names the redirect and where it pointed
   * (Firefox). Kage's chain check refuses either (F242).
   */
  readonly netErrors: {
    readonly tunnel: string | null;
    readonly deadProxy: string | null;
    readonly invalidRedirect: string | null;
  };
  /**
   * What the probe's window must read where the engine's document fixes
   * it, for an engine whose document holds the browser's values (Firefox:
   * the configuration it applies). Absent for an engine whose page reads
   * the browser's own (Chromium).
   */
  readonly documentReads?: (document: FingerprintDocument) => DocumentReads;
  /**
   * The same persona's document as the engine's previous browser major made
   * it, for an engine that moves documents to a new major and keeps the
   * profile before its first start under it (Firefox). Absent: the suite
   * does not move a persona.
   */
  readonly olderDocument?: (document: FingerprintDocument) => FingerprintDocument;
  /**
   * Whether a frame of one site, inside a page of another, sees nothing of
   * the storage its site set as the first party, as in the browser nobody
   * configured (true for both engines since the Chrome switch audit).
   * `false` would record a measured tell of an engine, with its cause, so
   * that the test notices when it changes.
   */
  readonly thirdPartyStoragePartitioned: boolean;
  /**
   * The file in a persona's profile directory where the engine keeps the
   * heads of the pages its browser keeps, for a page the browser
   * revalidates (Firefox, whose driver gives only the wire's `304`; F178).
   * Absent for an engine whose debugger names the page the tab shows
   * (Chromium).
   */
  readonly keptHeadsFile?: string;
  /**
   * Every tab of a context's browser by the address it shows, those whose
   * site has not answered included (F280): the tests' own look, which no
   * page notices.
   */
  readonly tabsOf: (context: EngineContext) => Promise<readonly string[]>;
  /**
   * Has the open page of a context open one more tab on `url`, as with a
   * press of its own (F280): the browser opens no tab for a script nobody
   * pressed a button for.
   */
  readonly opensAnother: (context: EngineContext, url: string) => Promise<void>;
}

/** Values of the probe's window that a fingerprint document fixes; a field left out is not compared. */
export interface DocumentReads {
  readonly user_agent?: string;
  readonly platform?: string;
  readonly oscpu?: string;
  readonly app_version?: string;
  readonly hardware_concurrency?: number;
  readonly screen?: {
    readonly width: number;
    readonly height: number;
    readonly avail_width: number;
    readonly avail_height: number;
    readonly color_depth: number;
  };
  readonly webgl?: { readonly vendor: string; readonly renderer: string };
}

const SEEDS = {
  first: '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac',
  other: '0b6d1f4e8a2c5397b1d3f5a7c9e0b2d4f6a8c0e2b4d6f8a1c3e5a7c9e1b3d5f7',
};
const LANGUAGES = ['de-DE', 'de', 'en-US', 'en'];
const SCREEN = { min_width: 1600, max_width: 1920, min_height: 900, max_height: 1080 };
const NO_CAPTURE: CaptureOptions = {
  dom: false,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: null,
};
const DOM: CaptureOptions = { ...NO_CAPTURE, dom: true };

/** How many pixels high a PNG or a baseline or progressive JPEG is. */
function heightOf(image: Buffer): number {
  if (image.subarray(1, 4).toString('latin1') === 'PNG') {
    return image.readUInt32BE(20);
  }
  if (image.subarray(8, 12).toString('latin1') === 'WEBP') {
    // The canvas of the long form, or the frame of the short one.
    return image.subarray(12, 16).toString('latin1') === 'VP8X'
      ? image.readUIntLE(27, 3) + 1
      : image.readUInt16LE(28) & 0x3fff;
  }
  // The segments of a JPEG, up to the one that begins its frame.
  for (let at = 2; at < image.length; at += 2 + image.readUInt16BE(at + 2)) {
    if ([0xc0, 0xc1, 0xc2].includes(image.readUInt8(at + 1))) {
      return image.readUInt16BE(at + 5);
    }
  }
  throw new Error('no size in the picture');
}

/**
 * The first pixel of each row of a PNG of eight bits a colour. Nothing is
 * left of it, so that every filter but none and `Sub` adds the pixel above,
 * `Average` half of it.
 */
function firstPixels(png: Buffer): number[][] {
  const parts: Buffer[] = [];
  for (let at = 8; at < png.length; at += 12 + png.readUInt32BE(at)) {
    if (png.subarray(at + 4, at + 8).toString('latin1') === 'IDAT') {
      parts.push(png.subarray(at + 8, at + 8 + png.readUInt32BE(at)));
    }
  }
  const data = inflateSync(Buffer.concat(parts));
  const row = 1 + png.readUInt32BE(16) * (png.readUInt8(25) === 6 ? 4 : 3);
  let above = [0, 0, 0];
  return Array.from({ length: heightOf(png) }, (_, y) => {
    const filter = data.readUInt8(y * row);
    above = above.map((value, colour) => {
      const added = filter < 2 ? 0 : filter === 3 ? value >> 1 : value;
      return (data.readUInt8(y * row + 1 + colour) + added) & 0xff;
    });
    return above;
  });
}

/**
 * The recognisers Kage sends from the shipped `policies/consent-dialogs.yaml`
 * (F89), as `kage-core` writes them; a Rust test keeps the file equal to
 * what Kage sends, so that these tests answer the fixture's dialogs with the
 * shipped recognisers.
 */
const SHIPPED_CONSENT = JSON.parse(
  readFileSync(
    fileURLToPath(new URL('../../../../../tests/fixtures/consent/shipped.json', import.meta.url)),
    'utf8',
  ),
) as Omit<ConsentOptions, 'answer'>;

/** What the two browsers were measured to take for a CSS selector, and to refuse (F701). */
const SELECTORS = JSON.parse(
  readFileSync(
    fileURLToPath(new URL('../../../../../tests/fixtures/selectors.json', import.meta.url)),
    'utf8',
  ),
) as Record<'taken' | 'refused' | 'taken_by_chromium' | 'taken_by_firefox', string[]>;

/** The engine's context as the tests of the tabs a page opens see it (F280). */
interface Fronts {
  front(): Promise<void>;
}

const headerOf = (request: FixtureRequest | undefined, name: string) =>
  request?.headers.find(([key]) => key.toLowerCase() === name)?.[1] ?? null;

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * A letter composed with a dead key: the dead key's `code`, the letter, its
 * `code` and `keyCode`, the accent shown while composing, the letter made.
 */
type Composed = readonly [string, string, string, number, string, string];

/**
 * The key presses, composition and input events of a composed letter as
 * each browser gives them on a Linux display with GTK's simple input
 * method (F228; spec §10.4), as `compositionsOf` writes them.
 */
function compositionEvents(
  engine: string,
  [deadCode, letter, code, keyCode, accent, made]: Composed,
): string[] {
  return engine === 'firefox'
    ? [
        // GTK's input method: the dead key opens a composition that shows
        // the accent; the letter's key, named as the plain letter and with
        // no `keypress`, empties and ends it, and the letter it made is
        // inserted as text.
        `keydown Dead ${deadCode} 0`,
        'compositionstart ""',
        `compositionupdate "${accent}"`,
        `beforeinput insertCompositionText "${accent}" composing`,
        `input insertCompositionText "${accent}" composing`,
        `keydown ${letter} ${code} ${keyCode} composing`,
        'compositionupdate ""',
        'beforeinput insertCompositionText "" composing',
        'input insertCompositionText "" composing',
        'compositionend ""',
        'input insertCompositionText ""',
        `beforeinput insertText "${made}"`,
        `input insertText "${made}"`,
      ]
    : [
        // Chrome names both keys `Process` and ends the composition with
        // the letter it made.
        `keydown Process ${deadCode} 229`,
        'compositionstart ""',
        `compositionupdate "${accent}"`,
        `beforeinput insertCompositionText "${accent}" composing`,
        `input insertCompositionText "${accent}" composing`,
        `keydown Process ${code} 229 composing`,
        `compositionupdate "${made}"`,
        `beforeinput insertCompositionText "${made}" composing`,
        `input insertCompositionText "${made}" composing`,
        `compositionend "${made}"`,
      ];
}

/** Defines the parity suite for one engine. Call it from that engine's test file. */
export function defineParitySuite(subject: ParitySubject): void {
  vi.setConfig({ testTimeout: 240_000, hookTimeout: 240_000 });

  // Shadow vitest's own, so that a new test is in one part by itself.
  const { it, describe } = testsOfPart(
    { it: everyIt, describe: everyDescribe },
    process.env['KAGE_PARITY_PART'],
  );

  let site: FixtureSite;
  let proxy: TestProxy;
  let root: string;
  let engine: Engine;
  let env: OperationEnv;
  let persona: FingerprintDocument;
  let otherPersona: FingerprintDocument;

  /** A name only the test proxy can resolve: plain http, not a secure context. */
  const named = (pathname: string) => `http://fixture.kage.test${pathname}`;
  /** A loopback name: a secure context, and still through the proxy. */
  const secure = (pathname: string) => `http://fixture.localhost:${site.port}${pathname}`;

  const generate = async (seed: string) =>
    (
      await engine.generatePersona({
        seed,
        claimed_os: subject.claimedOs,
        languages: LANGUAGES,
        generator: GENERATOR[subject.name],
        screen: SCREEN,
      })
    ).fingerprint as FingerprintDocument;

  const openRequest = (
    document: FingerprintDocument,
    profile: string,
    change: Partial<OpenContextRequest> = {},
  ): OpenContextRequest => ({
    persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
    fingerprint: document,
    proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
    locale: 'de-DE',
    languages: LANGUAGES,
    timezone: 'Europe/Berlin',
    geolocation: { latitude: 52.52, longitude: 13.405, accuracy_m: 35 },
    screen: document.native.screen,
    profile_dir: `personas/${profile}`,
    ...change,
  });

  const go = (
    context: EngineContext,
    url: string,
    change: Partial<NavigateRequest> = {},
  ): Promise<PageResult> =>
    context.navigate({ url, wait: { until: 'load' }, capture: NO_CAPTURE, ...change }, env);

  /** Loads the page `from` in a tab, and has a visit click its link to `url` there, as a crawl does. */
  const follow = async (
    context: EngineContext,
    from: string,
    url: string,
    { behavior, ...change }: Partial<NavigateRequest> = {},
  ): Promise<PageResult> => {
    const tab = 'crawl';
    await go(context, from, { tab });
    return go(context, url, {
      ...change,
      tab,
      behavior: { ...behavior, entry: { from_url: from, max_backs: 0 } },
    });
  };

  /** What the engine warned of since the latest context was opened, in order. */
  const warnings: string[] = [];

  /** When the hand of the persona comes over a page, by the seed of the visit: an early one and a late one (F724). */
  const comings = () => {
    const drawn = (seed: string) =>
      drawThinking(tempo(persona.seed), new SeededRandom(persona.seed, `behavior:${seed}`));
    const seeds = Array.from({ length: 400 }, (_, nth) => (nth + 1).toString(16).padStart(64, '0'));
    const [early, late] = [
      seeds.reduce((best, seed) => (drawn(seed) < drawn(best) ? seed : best)),
      seeds.reduce((best, seed) => (drawn(seed) > drawn(best) ? seed : best)),
    ];
    return { early, late, drawn };
  };

  async function withContext<T>(
    profile: string,
    run: (context: EngineContext) => Promise<T>,
    options: { document?: FingerprintDocument; change?: Partial<OpenContextRequest> } = {},
  ): Promise<T> {
    warnings.length = 0;
    const context = await engine.openContext(
      openRequest(options.document ?? persona, profile, options.change),
    );
    try {
      return await run(context);
    } finally {
      await context.close();
    }
  }

  const lastRequest = async (pathname: string) =>
    (await site.requests()).filter((request) => request.path === pathname).at(-1);

  /** The paths the site was asked for since its last reset that begin as given, in order. */
  const askedFor = async (start: string) =>
    (await site.requests())
      .map((request) => request.path)
      .filter((asked) => asked.startsWith(start));

  /** What one load of the leave recorder reported when its page went away. */
  const leaveReport = async (run: string): Promise<LeaveReport> => {
    for (let waited = 0; waited < 5000; waited += 100) {
      const found = (await site.reports()).find(
        (report) => report['page'] === 'leave' && report['run'] === run,
      );
      if (found !== undefined) {
        return found as unknown as LeaveReport;
      }
      await sleep(100);
    }
    throw new Error(`the page of the run ${run} reported nothing: it was not left`);
  };

  /**
   * Writes down what a test measured, where `KAGE_PARITY_NOTES` names a
   * file: numbers for the record of a milestone, one JSON line each. The
   * tests assert what must hold; this keeps what was seen.
   */
  const measured = (what: string, values: Record<string, unknown>) => {
    const file = process.env['KAGE_PARITY_NOTES'];
    if (file !== undefined && file !== '') {
      appendFileSync(file, `${JSON.stringify({ engine: subject.name, what, ...values })}\n`);
    }
  };

  /** How many events of each type a recorder saw, and when the first and last came. */
  const kinds = (events: readonly { type: string; t: number }[]) => ({
    count: Object.fromEntries(
      [...new Set(events.map((event) => event.type))].map((type) => [
        type,
        events.filter((event) => event.type === type).length,
      ]),
    ),
    first_t: events[0]?.t ?? null,
    last_t: events.at(-1)?.t ?? null,
  });

  const probe = async (context: EngineContext): Promise<ProbeReport> => {
    const result = await go(context, secure('/probe/'), {
      wait: { until: 'load', selector: '#kage-probe-report[data-done]' },
      capture: DOM,
    });
    const json =
      /<script type="application\/json" id="kage-probe-report"[^>]*>([\s\S]*?)<\/script>/.exec(
        result.dom_html ?? '',
      )?.[1];
    const report = parseProbeReport(
      (json ?? '').replaceAll('&lt;', '<').replaceAll('&gt;', '>').replaceAll('&amp;', '&'),
    );
    if (report === null) {
      throw new Error(`the probe published no report: ${result.error?.message ?? 'no error'}`);
    }
    return report;
  };

  const flow = async (
    context: EngineContext,
    request: Omit<FlowRequest, 'capture'> & { capture?: FlowRequest['capture'] },
  ) => {
    const events: FlowEvent[] = [];
    await context.flow({ capture: NO_CAPTURE, ...request }, env, (event) => events.push(event));
    const steps = events.filter((event) => event.type === 'step');
    const final = events.find((event) => event.type === 'final');
    if (final === undefined) {
      throw new Error('the flow sent no final event');
    }
    return { events, steps, final };
  };

  beforeAll(async () => {
    if (userInfo().uid === 0) {
      throw new Error(
        'these tests start browsers with their sandbox, which does not run as root: run them as another user',
      );
    }
    site = await startFixtureSite();
    proxy = await startTestProxy({ httpPort: site.port });
    root = await mkdtemp(path.join(tmpdir(), `kage-parity-${subject.name}-`));
    engine = await subject.createEngine({
      personasDir: path.join(root, 'personas'),
      gl: 'llvmpipe',
      selftestPages: [{ id: 'probe', url: secure('/probe/'), kind: 'probe' }],
      log: { ...silentLog, warn: (_fields, message) => warnings.push(message) },
    });
    env = {
      artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
      defaultArtifactPrefix: 'sidecar/test',
    };
    persona = await generate(SEEDS.first);
    otherPersona = await generate(SEEDS.other);
  });

  afterAll(async () => {
    try {
      await engine.close();
      await proxy.stop();
      await site.stop();
    } finally {
      await removeTempFolder(root);
    }
  });

  describe(`engine parity: ${subject.name}`, () => {
    it('generates the same fingerprint for the same seed, and another for another', async () => {
      expect(await generate(SEEDS.first)).toEqual(persona);
      expect(persona).toMatchObject({
        engine: subject.name,
        claimed_os: subject.claimedOs,
        seed: SEEDS.first,
      });
      expect(otherPersona.seed).toBe(SEEDS.other);
      expect(JSON.stringify(otherPersona.generated)).not.toBe(JSON.stringify(persona.generated));
      expect(engine.status().browserVersion).toBe(persona.browser_version);
    });

    it('captures a page through the authenticated proxy: document, XHR, screenshot, PDF', async () => {
      await site.reset();
      const before = proxy.log.length;
      const result = await withContext('capture', (context) =>
        go(context, named('/'), {
          wait: { until: 'network_idle', selector: 'body[data-items]' },
          capture: {
            dom: true,
            raw: true,
            xhr: { content_types: ['application/json'], max_bytes: 1_000_000 },
            console: true,
            screenshot: { full_page: false, format: 'webp', quality: 70 },
            pdf: {},
          },
          artifact_prefix: 'requests/r1',
        }),
      );
      expect(result.error).toBeNull();
      expect(result).toMatchObject({
        url: named('/'),
        final_url: named('/'),
        status: 200,
        http_version: 'http/1.1',
        title: 'Fixture home',
        redirects: [],
        dom_truncated: false,
        xhr_dropped: 0,
        console_capture: 'browser_log',
        side_effects: ['beforeprint', 'afterprint'],
        behavior: null,
        challenge: { interstitial: false, vendors: [], script_hosts: ['fixture.kage.test'] },
      });
      expect(result.dom_html).toContain('<li>gamma</li>');
      expect(result.raw_body).toMatchObject({ truncated: false, encoding: 'utf8' });
      expect(result.raw_body?.data).toContain('<script src="/app.js"></script>');
      expect(result.raw_body?.data).not.toContain('<li>gamma</li>');
      expect(
        result.headers.some(
          (header) => header.name === 'set-cookie' && header.value.startsWith('visits=1'),
        ),
      ).toBe(true);
      // Both ways a script asks, filtered by media type.
      expect(
        result.xhr.map((entry) => [entry.kind, new URL(entry.url).pathname, entry.status]).sort(),
      ).toEqual([
        ['fetch', '/api/items', 200],
        ['xhr', '/api/time', 200],
      ]);
      expect(
        JSON.parse(result.xhr.find((entry) => entry.kind === 'fetch')?.body?.data ?? '{}'),
      ).toEqual({ items: [{ name: 'alpha' }, { name: 'beta' }, { name: 'gamma' }] });
      // The files are where the result says, with the size and the hash it says.
      expect(result.screenshot?.content_type).toBe(subject.webpScreenshot);
      expect(result.screenshot?.path).toMatch(/^requests\/r1\/[a-z0-9]+-screenshot\.(webp|png)$/);
      for (const artifact of [result.screenshot, result.pdf]) {
        const file = await readFile(path.join(root, 'artifacts', artifact?.path ?? ''));
        expect(file.byteLength).toBe(artifact?.bytes);
        expect(file.byteLength).toBeGreaterThan(500);
      }
      const pdf = await readFile(path.join(root, 'artifacts', result.pdf?.path ?? ''));
      expect(pdf.subarray(0, 5).toString('latin1')).toBe('%PDF-');
      // Firefox prints on its persona's paper, US Letter here, and says so (F340).
      expect(result.capture_notes.map((note) => [note.capture, note.kind])).toEqual(
        subject.name === 'chromium' ? [] : [['pdf', 'options_ignored']],
      );
      // Everything went through the proxy, with the persona's credentials.
      const asked = proxy.log.slice(before).filter((entry) => entry.target.startsWith('fixture.'));
      const relayed = asked.filter((entry) => entry.relayed);
      expect(relayed.length).toBeGreaterThanOrEqual(5);
      expect(relayed.every((entry) => entry.kind === 'http' && entry.authorized)).toBe(true);
    });

    it('follows redirects, reports every hop, and sends loopback through the proxy too', async () => {
      await withContext('redirects', async (context) => {
        const result = await go(context, named('/redirect/a'), { capture: DOM });
        expect(result).toMatchObject({
          url: named('/redirect/a'),
          final_url: named('/landing?from=redirect'),
          status: 200,
          title: 'Landing',
          redirects: [
            { url: named('/redirect/a'), status: 302, location: '/redirect/b' },
            { url: named('/redirect/b'), status: 301, location: '/landing?from=redirect' },
          ],
        });
        expect(result.headers.find((header) => header.name === 'x-fixture')?.value).toBe('landing');
        // A typed navigation: no referer.
        expect(headerOf(await lastRequest('/landing?from=redirect'), 'referer')).toBeNull();

        const before = proxy.log.length;
        const loopback = await go(context, `http://127.0.0.1:${site.port}/landing`);
        expect(loopback.status).toBe(200);
        expect(
          proxy.log.slice(before).filter((entry) => entry.target === `127.0.0.1:${site.port}`)
            .length,
        ).toBeGreaterThanOrEqual(1);
      });
    });

    it('leaves in the page only what a capture is known to fire', async () => {
      // What one load of the events page noticed while it was the page.
      const events = async (run: string) =>
        (await site.reports())
          .filter((report) => report['page'] === 'events' && report['run'] === run)
          .map((report) => String(report['what']))
          .filter((event) => !['pagehide', 'visibilitychange', 'blur', 'focus'].includes(event));
      const wait = { until: 'load' as const, selector: 'body[data-ready]', extra_ms: 300 };

      await withContext('events', async (context) => {
        await site.reset();
        const plain = await go(context, named('/events.html?plain'), {
          wait,
          capture: {
            ...NO_CAPTURE,
            dom: true,
            raw: true,
            console: true,
            screenshot: { full_page: false, format: 'png' },
          },
        });
        expect(plain.side_effects).toEqual([]);
        const image = await readFile(path.join(root, 'artifacts', plain.screenshot?.path ?? ''));
        expect(image.subarray(1, 4).toString('latin1')).toBe('PNG');
        await sleep(300);
        // The page saw itself load and nothing else: no resize, no DOM change.
        expect(await events('plain')).toEqual(['ready']);

        const full = await go(context, named('/events.html?full'), {
          wait,
          capture: { ...NO_CAPTURE, screenshot: { full_page: true, format: 'jpeg' } },
        });
        expect(full.side_effects).toEqual(subject.fullPageSideEffects);
        expect(full.screenshot?.path).toMatch(/-screenshot\.jpg$/);
        await sleep(300);
        expect(new Set((await events('full')).slice(1))).toEqual(
          new Set(subject.fullPageSideEffects),
        );

        // One larger than Firefox draws, which is asked for twice there (F333).
        const cut = await go(context, named('/events.html?cut'), {
          wait,
          capture: { ...NO_CAPTURE, screenshot: { full_page: true, format: 'png' } },
        });
        expect(cut.screenshot).not.toBeNull();
        await sleep(300);
        expect(new Set((await events('cut')).slice(1))).toEqual(
          new Set(subject.fullPageSideEffects),
        );

        const printed = await go(context, named('/events.html?printed'), {
          wait,
          capture: { ...NO_CAPTURE, pdf: {} },
        });
        expect(printed.side_effects).toEqual(['beforeprint', 'afterprint']);
        await sleep(300);
        expect(await events('printed')).toEqual(['ready', 'beforeprint', 'afterprint']);
        expect(await events('plain')).toEqual(['ready']);

        // A flow's pictures: a step's, and its last page's (F354).
        const viewport = { full_page: false, format: 'png' } as const;
        const run = await flow(context, {
          actions: [
            { action: 'goto', url: named('/events.html?flow') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'screenshot', options: viewport },
          ],
          capture: { ...NO_CAPTURE, screenshot: viewport },
        });
        expect(run.steps.map((step) => step.ok)).toEqual([true, true, true]);
        expect(run.final.result.screenshot).not.toBeNull();
        await sleep(300);
        expect(await events('flow')).toEqual(['ready']);

        // What a step's capture fires is named with that step (F583).
        const fired = await flow(context, {
          actions: [
            { action: 'goto', url: named('/events.html?steps') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'screenshot', options: { full_page: true, format: 'png' } },
            { action: 'pdf', options: {} },
          ],
        });
        expect(
          fired.steps.map((step) => step.capture?.side_effects ?? null),
          JSON.stringify(fired.steps.map((step) => step.error)),
        ).toEqual([null, null, subject.fullPageSideEffects, ['beforeprint', 'afterprint']]);
        expect(fired.final.result.side_effects).toEqual([]);
        await sleep(300);
        expect(new Set((await events('steps')).slice(1))).toEqual(
          new Set([...subject.fullPageSideEffects, 'beforeprint', 'afterprint']),
        );
      });
    });

    it('keeps a page taller than a picture may be, with the picture cut where the browser cannot draw it whole (F333)', async () => {
      await withContext('tall', async (context) => {
        for (const format of ['png', 'jpeg'] as const) {
          const result = await go(context, named('/tall'), {
            capture: { ...DOM, screenshot: { full_page: true, format } },
          });
          expect(result.error).toBeNull();
          expect(result.dom_html).toContain('A tall page');
          const image = await readFile(path.join(root, 'artifacts', result.screenshot?.path ?? ''));
          const height = heightOf(image);
          expect(height).toBeLessThan(40_000);
          expect(result.capture_notes).toEqual([
            {
              capture: 'screenshot',
              kind: 'cut',
              message: expect.stringMatching(
                new RegExp(`it holds its first \\d+ by ${height}$`),
              ) as string,
            },
          ]);
        }
        // The same context goes on, and a page that fits is taken as ever.
        const next = await go(context, named('/'), {
          capture: { ...DOM, screenshot: { full_page: true, format: 'png' } },
        });
        expect(next.error).toBeNull();
        expect(next.screenshot).not.toBeNull();
        expect(next.capture_notes).toEqual([]);
      });
    });

    it('keeps a page whose font never comes, with the picture or without it (F702)', async () => {
      await withContext('silent-font', async (context) => {
        for (const full_page of [false, true]) {
          const result = await go(context, named('/fonts/silent'), {
            capture: { ...DOM, screenshot: { full_page, format: 'png' } },
            wait: { until: 'domcontentloaded' },
            timeout_ms: 20_000,
          });
          measured('a font that never comes', {
            full_page,
            notes: result.capture_notes,
            timing: result.timing,
          });
          expect(result).toMatchObject({ status: 200, error: null });
          expect(result.dom_html).toContain('These words wait.');
          // Chrome draws the page in another font.
          const drawn = subject.name === 'chromium';
          expect(result.screenshot !== null).toBe(drawn);
          expect(result.capture_notes.map(({ capture, kind }) => [capture, kind])).toEqual(
            drawn ? [] : [['screenshot', 'not_taken']],
          );
          expect(result.missing.map(({ what }) => what)).toEqual(drawn ? [] : ['screenshot']);
        }
        const next = await go(context, named('/landing'), {
          capture: { ...DOM, screenshot: { full_page: false, format: 'png' } },
        });
        expect(next).toMatchObject({ error: null, capture_notes: [] });
        expect(next.screenshot).not.toBeNull();
      });
    }, 120_000);

    it('shows in every row of a full-page picture the row of the page, and says where it is cut (F578)', async () => {
      const read = async (capture: Pick<PageResult, 'screenshot' | 'capture_notes'>) => ({
        image: await readFile(path.join(root, 'artifacts', capture.screenshot?.path ?? '')),
        notes: capture.capture_notes.map(({ kind }) => kind),
      });
      const band = (y: number) =>
        [1, 6, 36].map((part) => 40 * (Math.floor(Math.floor(y / 200) / part) % 6));
      const wrong = (image: Buffer) =>
        firstPixels(image).findIndex((pixel, y) => String(pixel) !== String(band(y)));
      const at = (height: number) => named(`/tall/bands?height=${height}`);
      const png = { full_page: true, format: 'png' } as const;
      // As tall as Chrome draws, a row more, and taller than Firefox draws.
      const drawn = (height: number) =>
        subject.name === 'chromium' ? Math.min(height, 16_384) : height;
      await withContext('bands', async (context) => {
        for (const height of [16_384, 16_385]) {
          const { image, notes } = await read(
            await go(context, at(height), { capture: { ...NO_CAPTURE, screenshot: png } }),
          );
          expect(heightOf(image), String(height)).toBe(drawn(height));
          expect(wrong(image), String(height)).toBe(-1);
          expect(notes, String(height)).toEqual(drawn(height) === height ? [] : ['cut']);
        }
        const run = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: at(40_000) },
            { action: 'screenshot', options: png },
          ],
        });
        const capture = run.steps[1]?.capture;
        if (capture == null) {
          throw new Error(JSON.stringify(run));
        }
        const step = await read(capture);
        expect(heightOf(step.image)).toBeLessThan(40_000);
        expect(wrong(step.image)).toBe(-1);
        expect(step.notes).toEqual(['cut']);
        // A side of a WebP is a pixel shorter; Firefox gives a PNG for it.
        const webp = await read(
          await go(context, at(16_384), {
            capture: { ...NO_CAPTURE, screenshot: { full_page: true, format: 'webp' } },
          }),
        );
        expect(heightOf(webp.image)).toBe(subject.name === 'chromium' ? 16_383 : 16_384);
        expect(webp.notes).toEqual(subject.name === 'chromium' ? ['cut'] : []);
      });
    }, 150_000);

    it('reads a document of more than 8,000,000 characters whole', async () => {
      await withContext('long-document', async (context) => {
        const result = await go(context, named('/long-document'), {
          capture: DOM,
          max_body_bytes: 20_000_000,
        });
        expect(result.error).toBeNull();
        expect(result.dom_truncated).toBe(false);
        const [before = '', after = ''] = (result.dom_html ?? '').split(
          '\u{1F600}'.repeat(4_100_000),
        );
        expect(before.endsWith('<p id="long">'), before.slice(-40)).toBe(true);
        expect(after.startsWith('</p>'), after.slice(0, 40)).toBe(true);
        expect(after.trimEnd().endsWith('</html>')).toBe(true);
      });
    });

    it.each([
      {
        what: 'an answer',
        limits: { event: 64 * 1024 * 1024, answer: 2 * 1024 * 1024 },
        // Its document is read in messages of more than that.
        at: '/long-document',
      },
      {
        what: 'an event',
        limits: { event: 8 * 1024, answer: 64 * 1024 * 1024 },
        // The events that name the address are longer.
        at: `/landing?${'q'.repeat(9000)}`,
      },
    ])(
      'replaces a browser whose message is longer than its limit, and no other: $what',
      async ({ limits, at }) => {
        const warned: Record<string, unknown>[] = [];
        const bounded = await subject.createEngine({
          personasDir: path.join(root, 'personas'),
          gl: 'llvmpipe',
          selftestPages: [],
          messageLimits: limits,
          log: { ...silentLog, warn: (fields) => warned.push(fields) },
        });
        try {
          await withContext('goes-on', async (other) => {
            const open = () => bounded.openContext(openRequest(otherPersona, 'bounded'));
            const context = await open();
            expect(await go(context, named('/landing'), { capture: DOM })).toMatchObject({
              error: null,
              title: 'Landing',
            });
            expect(context.worn ?? null).toBeNull();
            expect(warned).toEqual([]);
            const ended = await go(context, named(at), {
              capture: DOM,
              max_body_bytes: 20_000_000,
            });
            expect(ended).toMatchObject({ error: { code: 'aborted' }, dom_html: null });
            await vi.waitFor(
              () => {
                expect(context.worn).toBe('the browser ended');
              },
              { timeout: 10_000 },
            );
            const told = warned.filter((fields) => 'bytes' in fields);
            expect(told).toEqual([
              {
                persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
                bytes: expect.any(Number) as number,
              },
            ]);
            expect(told[0]?.['bytes']).toBeGreaterThan(Math.min(limits.event, limits.answer));
            await context.close();
            // The other browser goes on, and this one starts again on its profile.
            expect(await go(other, named('/landing'))).toMatchObject({ error: null, status: 200 });
            const again = await open();
            expect(await go(again, named('/landing'))).toMatchObject({ error: null, status: 200 });
            await again.close();
          });
        } finally {
          await bounded.close();
        }
      },
    );

    it('reads a title up to 8192 characters, a document as its whole is cut, and long cells and log lines by their first characters', async () => {
      await withContext('long-texts', async (context) => {
        const whole = await go(context, named('/long-texts'), {
          capture: { ...DOM, console: true },
        });
        expect(whole.error).toBeNull();
        // The character at the limit is a pair, and is left out whole.
        expect(whole.title).toBe('t'.repeat(8191));
        const document = whole.dom_html ?? '';
        expect(document).toContain('aä漢\u{1F600}');
        expect(whole.dom_truncated).toBe(false);
        for (const entry of whole.console) {
          expect(entry.text.length).toBeLessThanOrEqual(8192);
        }
        if (subject.name === 'firefox') {
          const texts = whole.console.map((entry) => entry.text);
          expect(texts).toContain('m'.repeat(8192));
          expect(texts).toContain('after');
          expect(texts.some((text) => text.includes('e'.repeat(8000)))).toBe(true);
        }

        // At every byte of the characters that take several, and at the
        // document's own size.
        const start = Buffer.byteLength(document.slice(0, document.indexOf('aä漢')));
        const size = Buffer.byteLength(document);
        for (const limit of [start + 2, start + 5, start + 8, size - 1, size]) {
          const part = await go(context, named('/long-texts'), {
            capture: DOM,
            max_body_bytes: limit,
          });
          expect({ text: part.dom_html, truncated: part.dom_truncated }, String(limit)).toEqual(
            truncateText(document, limit),
          );
        }

        const { findings } = await context.selftest(
          {
            pages: [{ id: 'table', url: named('/long-texts'), kind: 'sannysoft', settle_ms: 0 }],
            expected: {
              claimed_os: subject.claimedOs,
              browser_major: subject.browserMajor,
              timezone: 'Europe/Berlin',
              languages: LANGUAGES,
            },
          },
          env,
        );
        expect(findings.map((finding) => finding.check)).toContain(`sannysoft.${'n'.repeat(1000)}`);
      });
    });

    it('reads a page nobody touched without granting it user activation', async () => {
      await withContext('untouched', async (context) => {
        // Everything a navigation reads of a page: a wait for a selector,
        // the title and the text right after `load`, the document at the
        // end. Meanwhile the page asks its browser, at `load`, 300 ms
        // later and 4 s later, whether a user has touched it.
        const result = await go(context, named('/activation/'), {
          wait: { until: 'load', selector: '#kage-activation-report[data-done]' },
          capture: DOM,
          timeout_ms: 30_000,
        });
        expect(result.error).toBeNull();
        // The captures were taken all the same.
        expect(result).toMatchObject({
          status: 200,
          title: 'Fixture activation recorder',
          behavior: null,
        });
        expect(result.dom_html).toContain('<h1 id="title">Activation recorder</h1>');
        const loaded = activationReportOf(result.dom_html);
        expect(loaded.samples.map((sample) => sample.at)).toEqual([
          'start',
          'load',
          'load+300ms',
          'load+4000ms',
        ]);
        for (const sample of loaded.samples) {
          expect(sample, sample.at).toMatchObject({
            is_active: false,
            has_been_active: false,
            // Sound waits for the user: a context made at any of the moments.
            audio_new: 'suspended',
            activating_input_events: 0,
          });
          expect(touched(sample), sample.at).toBe(false);
        }
        expect(loaded.untrusted_input_events).toBe(0);
        // Asked outright, the browser says what one nobody configured says.
        expect(loaded.autoplay_policy).toEqual(subject.autoplayPolicy);

        // The reads of a flow, then a mouse that only moves, then a click.
        // The flow starts in a fresh tab (F96) and loads the page itself.
        const run = await flow(context, {
          behavior: { seed: SEEDS.first },
          timeout_ms: 90_000,
          actions: [
            { action: 'goto', url: named('/activation/') },
            { action: 'wait_for', selector: '#press' },
            { action: 'assert', text_contains: 'Nobody has to touch it' },
            // The recorder is done four seconds after its load.
            {
              action: 'wait_for',
              selector: '#kage-activation-report[data-done]',
              timeout_ms: 15_000,
            },
            { action: 'wait_for', ms: 600 },
            { action: 'extract', capture: DOM },
            { action: 'hover', selector: '#far' },
            { action: 'wait_for', ms: 600 },
            { action: 'extract', capture: DOM },
            { action: 'click', selector: '#press' },
            { action: 'wait_for', ms: 600 },
            { action: 'extract', capture: DOM },
          ],
        });
        expect(run.steps.filter((step) => !step.ok)).toEqual([]);
        const [read, moved, clicked] = run.steps
          .filter((step) => step.action === 'extract')
          .map((step) => activationReportOf(step.capture?.dom_html ?? null).now);
        // Still nobody's: reading it again and again changed nothing.
        expect(read).toMatchObject({ is_active: false, has_been_active: false });
        expect(touched(read ?? never())).toBe(false);
        // Moving the mouse is input, and no reason for a browser to
        // believe that the user wants anything.
        expect(moved?.trusted_input_events).toBeGreaterThan((read?.trusted_input_events ?? 0) + 5);
        expect(moved).toMatchObject({
          is_active: false,
          has_been_active: false,
          activating_input_events: 0,
        });
        expect(touched(moved ?? never())).toBe(false);
        // A click is: activation comes from input, as it does for a person.
        expect(clicked).toMatchObject({ is_active: true, has_been_active: true });
        expect(clicked?.activating_input_events).toBeGreaterThanOrEqual(2);
        expect(run.final.behavior?.clicks).toBe(1);
      });
    });

    it('moves the mouse over every page of a visit once, however short that is (F724)', async () => {
      const found: Record<string, unknown> = {};
      await withContext('comes', async (context) => {
        await site.reset();
        const visit = async (run: string, behavior: NavigateRequest['behavior']) => {
          const { error, behavior: did } = await go(context, secure(`/leave/?run=${run}`), {
            tab: 'visit',
            wait: { until: 'load', selector: 'body[data-ready]' },
            dwell_ms: 2000,
            behavior,
          });
          expect(error, run).toBeNull();
          return did?.moves ?? null;
        };
        const short = { scroll_depth: 0 };
        const sent = {
          'comes-1': await visit('comes-1', { seed: SEEDS.first, ...short }),
          // The mouse rests over the page by now.
          'comes-2': await visit('comes-2', { seed: SEEDS.other, ...short }),
          'comes-3': await visit('comes-3', { seed: SEEDS.first, ...short, wander: false }),
          'comes-4': await visit('comes-4', { seed: SEEDS.first, mode: 'still' }),
        };
        await go(context, secure('/landing?from=comes'), { tab: 'visit' });
        for (const [run, moves] of Object.entries(sent)) {
          const left = await leaveReport(run);
          // A browser may say one or two itself of a mouse that rests over a new page.
          found[run] = [moves, left.moves > 5, left.wheels];
        }
      });
      measured('a short visit', found);
      expect(found).toEqual({
        'comes-1': [1, true, 0],
        'comes-2': [1, true, 0],
        'comes-3': [0, false, 0],
        'comes-4': [0, false, 0],
      });
    }, 120_000);

    it('moves the mouse over the page a link led to, too, whether it scrolls or not (F724)', async () => {
      const found: Record<string, unknown> = {};
      await withContext('comes-by-link', async (context) => {
        await site.reset();
        const visit = (url: string, behavior: NavigateRequest['behavior']) =>
          go(context, url, { tab: 'crawl', dwell_ms: 2000, timeout_ms: 60_000, behavior });
        for (const [run, depth, seed] of [
          ['comes-link', 0, SEEDS.other],
          ['comes-scroll', 0.3, SEEDS.first],
        ] as const) {
          const target = secure(`/leave/?run=${run}`);
          const from = secure(`/guard/link?to=${encodeURIComponent(target)}`);
          expect((await visit(from, { seed: SEEDS.first, wander: false })).error).toBeNull();
          const { behavior } = await visit(target, {
            seed,
            scroll_depth: depth,
            entry: { from_url: from, max_backs: 0 },
          });
          expect(behavior, run).toMatchObject({ clicks: 1, entry: { outcome: 'arrived' } });
          await go(context, secure('/landing?from=comes'), { tab: 'crawl' });
          const left = await leaveReport(run);
          found[run] = [left.moves > 5, left.wheels > 0];
        }
      });
      measured('a short visit by a link', found);
      expect(found).toEqual({ 'comes-link': [true, false], 'comes-scroll': [true, true] });
    }, 120_000);

    it('comes over a page it is to scroll at the time its seed gives', async () => {
      const { early, late, drawn } = comings();
      const came: number[] = [];
      await withContext('comes-when', async (context) => {
        // The first page of a tab may be slow to draw: it counts for nothing.
        for (const seed of [early, early, late]) {
          const visit = await go(context, named('/input/'), {
            tab: 'visit',
            wait: { until: 'load', selector: 'body[data-ready]' },
            capture: DOM,
            dwell_ms: 600,
            timeout_ms: 60_000,
            // Too little to turn the wheel for, whose rests are long on a page of so much text.
            behavior: { seed, scroll_depth: 0.01, wander: false },
          });
          expect(visit.behavior).toMatchObject({ moves: 1, clicks: 0 });
          const { events } = inputReportOf(visit.dom_html);
          const moves = events.filter((event) => event.type === 'mousemove');
          // The browser may say one or two itself of a mouse that rests over a new page.
          came.push(moves[2]?.t ?? Number.NaN);
        }
      });
      const apart = drawn(late) - drawn(early);
      measured('when the hand comes over a page', { came, apart });
      expect(apart).toBeGreaterThan(900);
      expect((came[2] ?? 0) - (came[1] ?? 0)).toBeGreaterThan(apart / 2);
    }, 120_000);

    it('sends nothing at all on a still visit, and reports the visit all the same', async () => {
      await withContext('still', async (context) => {
        await site.reset();
        const run = 'still-1';
        const leave = secure(`/leave/?run=${run}`);
        // The engine holds the rule of the contract too: a still visit that
        // asks for a hand is refused, and nothing is loaded for it.
        await expect(
          go(context, leave, {
            behavior: { seed: SEEDS.first, mode: 'still', scroll_depth: 0.5, wander: true },
          }),
        ).rejects.toMatchObject({ code: 'invalid_request' });
        expect(await askedFor('/leave/')).toEqual([]);

        // The visit and the typed address that leaves it share a tab, so
        // that the page is left by a navigation and says what it saw: a
        // page whose tab closes (a fresh tab, F96) sends no farewell in
        // Firefox.
        const began = Date.now();
        const visit = await go(context, leave, {
          tab: 'visit',
          wait: { until: 'load', selector: 'body[data-ready]' },
          dwell_ms: 1500,
          behavior: { seed: SEEDS.first, mode: 'still' },
        });
        const took = Date.now() - began;
        expect(visit.error).toBeNull();
        expect(visit).toMatchObject({ status: 200, final_url: leave, title: 'Leave' });
        expect(visit.behavior).toEqual({
          seed: SEEDS.first,
          profile_id: motorProfile(persona.seed).id,
          entry: null,
          dwell_ms: 1500,
          moves: 0,
          positions: 0,
          overshoots: 0,
          clicks: 0,
          notches: 0,
          keys: 0,
          typos: 0,
          wanders: 0,
          patience_ms: null,
          scroll_reached: null,
          scroll_ended_by: null,
          consent: null,
        });
        expect(took).toBeGreaterThanOrEqual(1500);
        // Arrived as a typed address arrives.
        const arrived = await lastRequest(`/leave/?run=${run}`);
        expect(headerOf(arrived, 'referer')).toBeNull();
        expect(headerOf(arrived, 'sec-fetch-site')).toBe('none');

        // Left by a typed address too; then the page says what it saw of its visitor.
        const next = await go(context, secure('/landing?from=still'), { tab: 'visit' });
        expect(next.error).toBeNull();
        const left = await leaveReport(run);
        const saw = left.events.map((event) => event.type);
        measured('a still visit', {
          took_ms: took,
          saw,
          moves: left.moves,
          first_move: left.firstMove,
          wheels: left.wheels,
          activation: left.activation,
        });
        // No wheel, no button, no key, and nothing a browser takes for its user.
        expect(left).toMatchObject({ wheels: 0, scrollY: 0, activation: false });
        expect(pressesOf(left)).toEqual([]);
        // And no hand: Chrome itself tells a page that has just loaded
        // where a resting pointer is, with one `mousemove` about 100 ms in,
        // as it does on a person's machine (docs/runbooks/engine-chromium.md);
        // Firefox tells nothing. Any other movement, and any during the
        // dwell, would have been sent.
        expect(left.moves).toBeLessThanOrEqual(1);
        if (left.moves === 1) {
          expect(left.firstMove).toBe(left.lastMove);
          expect(left.firstMove ?? Number.NaN).toBeLessThan(1000);
        } else {
          expect(left.firstMove).toBeNull();
        }
        for (const input of ['untrusted-mousemove', 'keydown', 'keyup']) {
          expect(saw, input).not.toContain(input);
        }
        expect(saw).toContain('pagehide');
      });
    });

    it('keeps cookies across two opens of one persona and not across personas', async () => {
      const visits = (result: PageResult) =>
        /visits=(\d+)/.exec(
          result.headers.find((header) => header.name === 'set-cookie')?.value ?? '',
        )?.[1];
      expect(visits(await withContext('returning', (context) => go(context, named('/'))))).toBe(
        '1',
      );
      expect(visits(await withContext('returning', (context) => go(context, named('/'))))).toBe(
        '2',
      );
      expect(visits(await withContext('stranger', (context) => go(context, named('/'))))).toBe('1');
    });

    it('shows the same browser on every open of one fingerprint', async () => {
      const seen = async (context: EngineContext) => ({
        ...(await probe(context)),
        applied: context.applied,
      });
      const first = await withContext('same-1', seen);
      measured('the window of a persona', {
        applied: first.applied,
        hardware_concurrency: first.scopes.window.hardware_concurrency,
        screen: first.scopes.window.screen,
        webgl: first.scopes.window.webgl,
      });
      const second = await withContext('same-2', seen);
      expect(second.scopes).toEqual(first.scopes);
      expect(second.environment).toEqual(first.environment);
      // Another persona is another browser: each window shows what was
      // applied for its persona, and that is the persona's own document,
      // but that a browser that counts the CPUs it runs on (Chrome) has no
      // more of them than the host. Two personas that differ only in their
      // CPUs, and ask for more than a small host has, look alike there.
      const other = await withContext('same-3', seen, {
        document: otherPersona,
        change: { persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8f' },
      });
      expect(otherPersona.native).not.toEqual(persona.native);
      const host = allowedCpus().length;
      for (const [one, document] of [
        [first, persona],
        [other, otherPersona],
      ] as const) {
        expect(one.applied.screen).toEqual(document.native.screen);
        const asked = document.native.hardware_concurrency;
        expect(one.applied.hardware_concurrency).toBeGreaterThanOrEqual(Math.min(asked, host));
        expect(one.applied.hardware_concurrency).toBeLessThanOrEqual(asked);
        expect(one.scopes.window).toMatchObject({
          user_agent: first.scopes.window.user_agent,
          hardware_concurrency: one.applied.hardware_concurrency,
          screen: {
            width: one.applied.screen.width,
            height: one.applied.screen.height,
            color_depth: one.applied.screen.color_depth,
          },
        });
      }
    });

    it('passes the coherence probe in the window, every frame and both workers', async () => {
      await site.reset();
      const report = await withContext('coherence', probe);
      const findings = judgeProbe(
        report,
        {
          claimed_os: subject.claimedOs,
          browser_major: subject.browserMajor,
          timezone: 'Europe/Berlin',
          languages: LANGUAGES,
        },
        'probe',
        10,
      );
      expect(findings.filter((finding) => finding.status === 'fail')).toEqual([]);
      // Every scope reported: none was skipped as a warning.
      expect(findings.filter((finding) => finding.check.startsWith('scope.'))).toEqual([]);
      for (const check of [
        'coherence.fonts',
        'coherence.webgl',
        'fonts.foreign',
        'webgl.os',
        // Loading and reading the probe granted it nothing (spec §10.2).
        'automation.user_activation',
        'automation.audio_autoplay',
      ]) {
        expect(findings.find((finding) => finding.check === check)?.status, check).toBe('pass');
      }
      expect(report.automation).toMatchObject({
        webdriver: false,
        console_stack_reads: 0,
        getters_native: true,
        illegal_invocation_throws: true,
        navigator_own_properties: [],
      });
      // Workers measured fonts and read WebGL themselves.
      for (const scope of [report.scopes.worker, report.scopes.blob_worker]) {
        expect(scope?.fonts?.length).toBeGreaterThan(0);
        expect(scope?.webgl?.renderer).toBe(report.scopes.window.webgl?.renderer);
      }
      // A plain navigation carries neither of the two headers a cache that
      // was switched off sends.
      const navigation = (report.requests.navigation ?? []).map(([name]) => name.toLowerCase());
      expect(navigation).not.toContain('pragma');
      expect(navigation).not.toContain('cache-control');
      // Nothing of the driver is there for a page to find (the Camoufox 156
      // milestone measured both on Camoufox 152).
      for (const check of [
        'automation.driver_worker',
        'automation.extra_globals',
        'coherence.intl_language',
      ]) {
        expect(findings.find((finding) => finding.check === check)?.status, check).toBe('pass');
      }
      // What the window reads is what the document says, where it says it.
      if (subject.documentReads !== undefined) {
        const want = subject.documentReads(persona);
        const seen = report.scopes.window;
        expect({
          ...(want.user_agent === undefined ? {} : { user_agent: seen.user_agent }),
          ...(want.platform === undefined ? {} : { platform: seen.platform }),
          ...(want.oscpu === undefined ? {} : { oscpu: seen.oscpu }),
          ...(want.app_version === undefined ? {} : { app_version: seen.app_version }),
          ...(want.hardware_concurrency === undefined
            ? {}
            : { hardware_concurrency: seen.hardware_concurrency }),
          ...(want.screen === undefined
            ? {}
            : {
                screen: {
                  width: seen.screen?.width,
                  height: seen.screen?.height,
                  avail_width: seen.screen?.avail_width,
                  avail_height: seen.screen?.avail_height,
                  color_depth: seen.screen?.color_depth,
                },
              }),
          ...(want.webgl === undefined
            ? {}
            : { webgl: { vendor: seen.webgl?.vendor, renderer: seen.webgl?.renderer } }),
        }).toEqual(want);
      }
    });

    it.skipIf(subject.olderDocument === undefined)(
      'moves a persona of the previous browser to this one, which passes the probe, and keeps its profile first',
      async () => {
        const older = subject.olderDocument?.(persona);
        if (older === undefined) {
          return;
        }
        const moved = await engine.upgradePersona({ fingerprint: older });
        expect(moved.upgraded).toBe(true);
        // A persona that moves is one made new on this browser.
        expect(moved.fingerprint).toEqual(persona);
        expect(moved.summary.browser_major).toBe(subject.browserMajor);
        expect(await engine.upgradePersona({ fingerprint: persona })).toMatchObject({
          upgraded: false,
          fingerprint: persona,
        });
        // Its profile last ran under the previous major.
        const userData = path.join(root, 'personas', 'personas', 'moved', 'user-data');
        await mkdir(userData, { recursive: true });
        await writeFile(
          path.join(userData, 'compatibility.ini'),
          `[Compatibility]\nLastVersion=${String(subject.browserMajor - 1)}.0_20260101000000/20260101000000\n`,
        );
        await site.reset();
        const report = await withContext('moved', probe, {
          document: moved.fingerprint as FingerprintDocument,
        });
        const findings = judgeProbe(
          report,
          {
            claimed_os: subject.claimedOs,
            browser_major: subject.browserMajor,
            timezone: 'Europe/Berlin',
            languages: LANGUAGES,
          },
          'probe',
          10,
        );
        expect(findings.filter((finding) => finding.status === 'fail')).toEqual([]);
        // The profile as it was is kept on the personas volume.
        const note = JSON.parse(
          await readFile(
            path.join(
              root,
              'personas',
              '.upgrade',
              '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
              'upgrade.json',
            ),
            'utf8',
          ),
        ) as Record<string, unknown>;
        expect(note).toMatchObject({
          profile_dir: 'personas/moved',
          from_major: subject.browserMajor - 1,
        });
      },
    );

    it('keeps what a site stored as the first party out of its frames in other sites', async () => {
      await site.reset();
      await withContext('partition', async (context) => {
        // The frame's site stores a cookie and a value as the first party…
        await go(context, secure('/partition/set'), {
          wait: { until: 'load', selector: 'body[data-done]' },
        });
        // …and is then a frame in a page of another site.
        await go(
          context,
          named(`/partition/top?frame=${encodeURIComponent(secure('/partition/frame'))}`),
          {
            wait: { until: 'load', selector: 'body[data-done]' },
          },
        );
      });
      const report = (await site.reports()).find((entry) => entry['page'] === 'partition');
      measured('storage of a frame in another site', { report });
      // The first-party cookie is Lax by default and stays out of the frame
      // in both browsers. Camoufox 152 showed the frame both the cookie and
      // the stored value (its cookie behaviour was Playwright's 4, not
      // Firefox's 5).
      expect(report).toMatchObject({ cookie: '' });
      expect(report?.['stored']).toBe(subject.thirdPartyStoragePartitioned ? null : 'first-party');
    });

    // What Kage's http jar rests on (spec §6.4): a browser that began to mark
    // these cookies, or to reach them, would call for another rule there.
    it('lists a cookie of a frame’s partition unmarked, and deletes none there', async () => {
      await withContext('partitioned-cookie', async (context) => {
        await go(
          context,
          named(`/partition/top?frame=${encodeURIComponent(secure('/partition/cookie'))}`),
          { wait: { until: 'load', selector: 'body[data-done]' } },
        );
        // Only an https origin is told of `Secure` cookies.
        const origin = 'https://fixture.localhost';
        const framed = async () =>
          (await context.exportState({ origin })).cookies.filter(
            (cookie) => cookie.name === 'framed',
          );
        const [cookie = never(), ...others] = await framed();
        expect(others).toEqual([]);
        expect(cookie).toMatchObject({ value: '1', host_only: true, path: '/' });
        const deleted = await context.importState({
          origin,
          cookies: [{ ...cookie, value: '', expires_at: '2020-01-01T00:00:00.000Z' }],
        });
        expect(deleted).toEqual({
          imported: 0,
          rejected: [{ name: 'framed', domain: cookie.domain, reason: 'expired' }],
        });
        expect(await framed()).toEqual([cookie]);
      });
    });

    it('blocks a window a page opens with nobody’s click before it', async () => {
      await site.reset();
      await withContext('popup', (context) =>
        go(context, named('/popup.html'), { wait: { until: 'load', selector: 'body[data-done]' } }),
      );
      const report = (await site.reports()).find((entry) => entry['page'] === 'popup');
      // Camoufox 152 opened it: its popup blocker was off.
      expect(report).toMatchObject({ opened: false });
    });

    // A cookie without a `Path` has its page's directory, and an address has
    // no such limit as the contract's path.
    it('hands over the other cookies of a host with one of too long a path (F367)', async () => {
      await withContext('state-deep', async (context) => {
        await go(context, named('/set-cookies'));
        const deep = named(`/deep/${'p'.repeat(2100)}/a`);
        await go(context, deep);
        const { cookies } = await context.exportState({ origin: named('') });
        expect(cookies.map((cookie) => cookie.name).sort()).toEqual([
          'persistent',
          'scoped',
          'session_only',
        ]);
        // Chrome keeps it for that directory. Firefox, whose limit is 1,024
        // characters, lists it without a path and sends it nowhere: handed
        // over as one of `/` it would go to every page at level 1.
        await go(context, deep);
        await go(context, named('/cookies'));
        const sent = async (path: string) =>
          (await site.requests())
            .filter((request) => request.path.startsWith(path))
            .at(-1)
            ?.headers.find(([name]) => name.toLowerCase() === 'cookie')?.[1]
            ?.includes('deep=1');
        expect(await sent('/deep/')).toBe(subject.name === 'chromium');
        expect(await sent('/cookies')).toBe(false);
      });
    });

    // Of bytes in a value that are no UTF-8 Firefox makes U+FFFD. Chrome keeps
    // and sends them, and lists the cookie without them.
    it('hands over the other cookies of a host with one written in Latin-1 (F410)', async () => {
      await withContext('state-latin', async (context) => {
        await go(context, named('/latin-cookies'));
        const keeps = subject.name === 'chromium';
        /** What the site gets, a character for each byte. */
        const sent = async () => {
          await go(context, named('/cookies'));
          const last = (await site.requests()).filter(({ path }) => path === '/cookies').at(-1);
          return last?.headers.find(([name]) => name.toLowerCase() === 'cookie')?.[1]?.split('; ');
        };
        const value = keeps ? 'value=\u00f6v' : 'value=\u00ef\u00bf\u00bdv';
        expect(await sent()).toEqual([value, 'n\u00f6x=1', 'plain=1']);

        const { cookies } = await context.exportState({ origin: named('') });
        const moved = cookies.map((cookie) => `${cookie.name}=${cookie.value}`);
        expect(moved).toContain('plain=1');
        if (keeps) {
          expect(moved).toHaveLength(1);
          // Kage knows nothing of the browser's `value`, which stands.
          const [cookie = never()] = cookies;
          const own = { ...cookie, name: 'value', value: 'older' };
          expect(await context.importState({ origin: named(''), cookies: [own] })).toEqual({
            imported: 0,
            rejected: [{ name: 'value', domain: own.domain, reason: 'refused_by_browser' }],
          });
          expect(await sent()).toContain(value);
        } else {
          expect(moved).toContain('value=\ufffdv');
        }
      });
    });

    // Neither browser sends a cookie to a page whose path is only the part of
    // its own that is UTF-8. Chrome lists it with that part.
    it('hands over no cookie for more pages than the browser sends it to (F428)', async () => {
      await withContext('state-latin-path', async (context) => {
        await go(context, named('/latin-paths'));
        const sent = async () => {
          await go(context, named('/cookies'));
          const last = (await site.requests()).filter(({ path }) => path === '/cookies').at(-1);
          return last?.headers.find(([name]) => name.toLowerCase() === 'cookie')?.[1];
        };
        expect(await sent()).toBe('whole=1');

        const { cookies } = await context.exportState({ origin: named('') });
        const there = cookies.filter(({ path }) => path === '/cookies');
        expect(there.map(({ name }) => name)).toEqual(['whole']);
        // One of that name for the path itself is another cookie.
        const [cookie = never()] = there;
        const own = { ...cookie, name: 'cut', value: '2' };
        expect(await context.importState({ origin: named(''), cookies: [own] })).toEqual({
          imported: 1,
          rejected: [],
        });
        expect((await sent())?.split('; ').sort()).toEqual(['cut=2', 'whole=1']);
      });
    });

    // The http path keeps the order the browser sends cookies in, and learns
    // it from an export. Chrome sends a cookie last once its value changed,
    // Firefox where it was; a new one is last in both, one that was gone too.
    it('hands over cookies in the order it sends them, and puts them where the http path has them', async () => {
      await withContext('state-ordered', async (context) => {
        const last = subject.name === 'chromium';
        const set = (...pairs: string[]) => {
          const query = pairs.map((pair) => `set=${encodeURIComponent(pair)}`).join('&');
          return go(context, named(`/ordered-cookies?${query}`));
        };
        const held = async () => (await context.exportState({ origin: named('') })).cookies;
        const inOrder = async () => {
          const exported = (await held()).map(({ name, value }) => `${name}=${value}`);
          await go(context, named('/cookies'));
          const asked = (await site.requests()).filter(({ path }) => path === '/cookies').at(-1);
          const sent = asked?.headers.find(([name]) => name.toLowerCase() === 'cookie')?.[1] ?? '';
          expect(exported).toEqual(Buffer.from(sent, 'latin1').toString().split('; '));
          return exported.join(' ');
        };
        await set('a=1', 'b=1', 'gr\u00f6\u00dfe=1', 'd=1');
        await set('a=2', 'd=1', 'e=1');
        expect(await inOrder()).toBe(
          last ? 'b=1 gr\u00f6\u00dfe=1 d=1 a=2 e=1' : 'a=2 b=1 gr\u00f6\u00dfe=1 d=1 e=1',
        );

        // As Kage gives it one the http path renewed, one it ended and set
        // again, and a new one.
        const own = (await held()).find(({ name }) => name === 'b') ?? never();
        const cookies = [
          { ...own, name: 'd', value: '2' },
          { ...own, value: '', expires_at: '2026-01-01T00:00:00.000Z' },
          own,
          { ...own, name: 'f' },
        ];
        expect(await context.importState({ origin: named(''), cookies })).toEqual({
          imported: 3,
          rejected: [],
        });
        await go(context, named('/cookies'));
        expect(await inOrder()).toBe(
          last ? 'gr\u00f6\u00dfe=1 a=2 e=1 d=2 b=1 f=1' : 'a=2 gr\u00f6\u00dfe=1 d=2 e=1 b=1 f=1',
        );
      });
    });

    // Kage asks for this of Firefox only: Chrome takes one cookie at a time.
    it.runIf(subject.name === 'firefox')(
      'sends no request without a cookie that is set anew',
      async () => {
        await withContext('state-anew', async (context) => {
          await go(context, named('/ordered-cookies?set=a%3D1&asks=1'));
          const [own = never()] = (await context.exportState({ origin: named('') })).cookies;
          const cookies = [{ ...own, value: '', expires_at: '2026-01-01T00:00:00.000Z' }, own];
          for (let round = 0; round < 100; round += 1) {
            expect(await context.importState({ origin: named(''), cookies })).toEqual({
              imported: 1,
              rejected: [],
            });
          }
          const asked = (await site.requests()).filter(({ path }) =>
            path.startsWith('/ordered-cookies/'),
          );
          const sent = asked.map(
            ({ headers }) => headers.find(([name]) => name.toLowerCase() === 'cookie')?.[1],
          );
          expect(sent.length).toBeGreaterThan(100);
          expect(new Set(sent)).toEqual(new Set(['a=1']));
        });
      },
    );

    // The http path reads a header as its persona's browser does here
    // (`cookies.rs` of kage-http): a text without `=` is all name in Firefox
    // and all value in Chrome, which refuses a header with a tab inside.
    it('takes a cookie without a name or with a tab as the http path expects, and loses it to a deletion (F429, F430)', async () => {
      await withContext('state-nameless', async (context) => {
        await go(context, named('/nameless-cookies'));
        const sent = async () => {
          await go(context, named('/cookies'));
          const last = (await site.requests()).filter(({ path }) => path === '/cookies').at(-1);
          return last?.headers.find(([name]) => name.toLowerCase() === 'cookie')?.[1]?.split('; ');
        };
        const chrome = subject.name === 'chromium';
        const tabbed = chrome ? [] : ['tab=a\tb', 'late=1'];
        expect(await sent()).toEqual([chrome ? 'own' : 'flag=', 'plain=1', ...tabbed]);

        const { cookies } = await context.exportState({ origin: named('') });
        const cookie = cookies.find(({ name }) => ['', 'flag'].includes(name)) ?? never();
        expect(cookie).toMatchObject(
          chrome ? { name: '', value: 'own' } : { name: 'flag', value: '' },
        );
        // As Kage writes a deletion (`CookieChange::deletion`).
        const deletion = {
          ...cookie,
          value: cookie.name === '' ? 'gone' : '',
          expires_at: '2026-01-01T00:00:00.000Z',
        };
        expect(await context.importState({ origin: named(''), cookies: [deletion] })).toEqual({
          imported: 1,
          rejected: [],
        });
        expect(await sent()).toEqual(['plain=1', ...tabbed]);
      });
    });

    // Firefox makes U+FFFD of half a character pair as it stores the cookie;
    // Chrome keeps it, and JSON cannot carry it to Kage.
    it('hands over the other cookies of a host with one that holds half a character pair (F373)', async () => {
      await withContext('state-half', async (context) => {
        await go(context, named('/set-cookies'));
        await go(context, named('/half-cookies.html'), {
          wait: { until: 'load', selector: 'body[data-ready]' },
        });
        const { cookies } = await context.exportState({ origin: named('') });
        const keeps = subject.name === 'chromium';
        const moved = cookies.map(({ name, value }) => `${name}=${value}`).sort();
        const halves = moved.filter((cookie) => cookie.startsWith('half'));
        expect(moved.filter((cookie) => !halves.includes(cookie))).toEqual([
          'persistent=p1',
          'scoped=c1',
          'session_only=s1',
        ]);
        expect(halves).toHaveLength(keeps ? 0 : 2);
        if (!keeps) {
          expect(halves).toContain('half=a\ufffdz');
        } else {
          // Kage knows nothing of the browser's `half`, which stands.
          const sent = async () => {
            const echoed = await go(context, named('/cookies'), {
              capture: { ...NO_CAPTURE, raw: true },
            });
            return (JSON.parse(echoed.raw_body?.data ?? '{}') as { cookie: string }).cookie;
          };
          const before = await sent();
          expect(before).toContain('half=a');
          const [cookie = never()] = cookies.filter(({ name }) => name === 'session_only');
          const own = { ...cookie, name: 'half', value: 'older' };
          expect(await context.importState({ origin: named(''), cookies: [own] })).toEqual({
            imported: 0,
            rejected: [{ name: 'half', domain: own.domain, reason: 'refused_by_browser' }],
          });
          expect(await sent()).toBe(before);
        }
      });
    });

    // Firefox's driver gives and takes a name as bytes, Chrome's as a text.
    it('exports and imports a cookie whose name is not written in ASCII (F399)', async () => {
      await withContext('state-names', async (context) => {
        await go(context, named('/named-cookies.html'), {
          wait: { until: 'load', selector: 'body[data-ready]' },
        });
        /** What the site gets, a character for each byte. */
        const sent = async () => {
          await go(context, named('/cookies'));
          const last = (await site.requests()).filter(({ path }) => path === '/cookies').at(-1);
          const header = last?.headers.find(([name]) => name.toLowerCase() === 'cookie')?.[1];
          return (header ?? '').split('; ').sort();
        };
        const bytes = (text: string) => Buffer.from(text, 'utf8').toString('latin1');
        const names = ['header-\u00f6', 'header-\u{1f600}', 'script-\u00f6', 'script-\u20ac'];
        const latin = 'latin-\u00f6=1';
        const before = await sent();
        expect(before).toEqual([...names.map((name) => bytes(`${name}=\u00f6`)), latin].sort());

        const { cookies } = await context.exportState({ origin: named('') });
        const moved = cookies.filter(({ name }) => !name.startsWith('latin'));
        expect(moved.map(({ name, value }) => `${name}=${value}`).sort()).toEqual(
          names.map((name) => `${name}=\u00f6`).sort(),
        );
        if (subject.name === 'firefox') {
          // A name in Latin-1 is no text, and Firefox sends it as it is.
          expect(moved).toHaveLength(cookies.length);
        }

        // Each is the browser's own cookie again, and none beside it.
        const renewed = moved.map((cookie) => ({ ...cookie, value: 'new' }));
        expect(await context.importState({ origin: named(''), cookies: renewed })).toEqual({
          imported: names.length,
          rejected: [],
        });
        expect(await sent()).toEqual([...names.map((name) => bytes(`${name}=new`)), latin].sort());

        const past = new Date(Date.now() - 1000).toISOString();
        const ended = moved.map((cookie) => ({ ...cookie, value: '', expires_at: past }));
        expect(await context.importState({ origin: named(''), cookies: ended })).toEqual({
          imported: names.length,
          rejected: [],
        });
        expect(await sent()).toEqual([latin]);
      });
    });

    it('exports and imports the cookies of an IPv6 host and of a name with an underscore (F368)', async () => {
      await withContext('state-hosts', async (context) => {
        for (const origin of ['http://[2001:db8::1]', 'http://my_shop.kage.test']) {
          await go(context, `${origin}/set-cookies`);
          const asked = ExportStateRequestSchema.parse({ origin });
          const { cookies } = await context.exportState(asked);
          const [cookie = never()] = cookies.filter(({ name }) => name === 'session_only');
          // An address in its brackets, as Rust reads and writes it here.
          expect(cookie).toMatchObject({ domain: new URL(origin).hostname, host_only: true });
          const renewed = [{ ...cookie, value: 's2' }];
          expect(await context.importState({ origin, cookies: renewed })).toEqual({
            imported: 1,
            rejected: [],
          });
          const echoed = await go(context, `${origin}/cookies`, {
            capture: { ...NO_CAPTURE, raw: true },
          });
          const sent = (JSON.parse(echoed.raw_body?.data ?? '{}') as { cookie: string }).cookie;
          expect(sent.split('; ').sort()).toEqual(['persistent=p1', 'session_only=s2']);
        }
      });
    });

    it('exports and imports cookies as rows of http_cookies, and the storage of the page', async () => {
      const exported = await withContext('state-out', async (context) => {
        await go(context, named('/set-cookies'));
        await go(context, named('/storage.html'), {
          wait: { until: 'load', selector: 'body[data-ready]' },
        });
        return context.exportState({ origin: named(''), include_storage: true });
      });
      const byName = new Map(exported.cookies.map((cookie) => [cookie.name, cookie]));
      expect(byName.get('session_only')).toMatchObject({
        domain: 'fixture.kage.test',
        host_only: true,
        path: '/',
        expires_at: null,
      });
      expect(byName.get('persistent')).toMatchObject({ http_only: true, same_site: 'strict' });
      expect(byName.get('persistent')?.expires_at).not.toBeNull();
      expect(byName.get('scoped')).toMatchObject({ path: '/account' });
      expect(exported.local_storage).toEqual(
        expect.arrayContaining([
          { name: 'seen', value: '1' },
          { name: 'theme', value: 'dark' },
        ]),
      );
      expect(exported.session_storage).toEqual([{ name: 'step', value: '2' }]);

      await withContext('state-in', async (context) => {
        const imported = await context.importState({
          origin: named(''),
          cookies: [
            ...exported.cookies,
            { ...(exported.cookies[0] ?? never()), domain: 'elsewhere.test', name: 'foreign' },
          ],
        });
        expect(imported.imported).toBe(exported.cookies.length);
        expect(imported.rejected).toMatchObject([{ name: 'foreign', domain: 'elsewhere.test' }]);
        const echoed = await go(context, named('/cookies'), {
          capture: { ...NO_CAPTURE, raw: true },
        });
        const sent = (JSON.parse(echoed.raw_body?.data ?? '{}') as { cookie: string }).cookie;
        expect(sent).toContain('session_only=s1');
        expect(sent).toContain('persistent=p1');
        // The path-scoped cookie is not sent to another path.
        expect(sent).not.toContain('scoped=');

        // A cookie that expired deletes the browser's: a host's own, one of
        // the domain, and one it does not have, which is gone as well. It
        // deletes that one only: the same name for another path or for the
        // hosts below as well is another cookie.
        const persistent = byName.get('persistent') ?? never();
        const wide = { ...persistent, name: 'wide', host_only: false };
        const twins = [
          { ...persistent, value: 'deeper', path: '/account' },
          { ...persistent, value: 'below', host_only: false },
          { ...wide, value: 'own', host_only: true },
        ];
        await context.importState({ origin: named(''), cookies: [wide, ...twins] });
        const past = new Date(Date.now() - 1000).toISOString();
        const deleted = await context.importState({
          origin: named(''),
          cookies: [persistent, wide, { ...persistent, name: 'absent' }].map((cookie) => ({
            ...cookie,
            value: '',
            http_only: false,
            same_site: null,
            expires_at: past,
          })),
        });
        expect(deleted).toEqual({ imported: 3, rejected: [] });
        const left = await context.exportState({ origin: named('') });
        expect(left.cookies.map((cookie) => `${cookie.name}=${cookie.value}`).sort()).toEqual([
          'persistent=below',
          'persistent=deeper',
          'scoped=c1',
          'session_only=s1',
          'wide=own',
        ]);

        // Deleted and set again by one import, in that order: it is there.
        const again = { ...persistent, value: 'p2' };
        await context.importState({
          origin: named(''),
          cookies: [{ ...persistent, value: '', expires_at: past }, again],
        });
        const back = await context.exportState({ origin: named('') });
        const { name, value, path: under } = again;
        expect(
          back.cookies.some(
            (cookie) =>
              cookie.name === name &&
              cookie.value === value &&
              cookie.path === under &&
              cookie.host_only,
          ),
        ).toBe(true);
      });
    });

    it('never sends WebRTC traffic around the proxy', async () => {
      const lan = Object.values(networkInterfaces())
        .flat()
        .find((address) => address?.family === 'IPv4' && !address.internal)?.address;
      expect(lan, 'a non-loopback address to listen on').toBeDefined();
      const packets: number[] = [];
      const listener = dgram.createSocket('udp4');
      listener.on('message', (message) => packets.push(message.length));
      await new Promise<void>((resolve) => {
        listener.bind(0, lan, resolve);
      });
      try {
        await site.reset();
        await withContext('webrtc', (context) =>
          go(context, named(`/webrtc.html?stun=${lan ?? ''}:${listener.address().port}`), {
            wait: { until: 'load', selector: 'body[data-done]' },
          }),
        );
        const report = (await site.reports()).find((entry) => entry['page'] === 'webrtc') as
          { candidates: string[] } | undefined;
        // No packet left the browser for the STUN server, and no candidate
        // was gathered at all: not from asking one, and no host candidate,
        // not even as a `.local` name (F183).
        expect(packets).toEqual([]);
        expect(report?.candidates).toEqual([]);
      } finally {
        listener.close();
      }
    });

    it('reports a redirect to a scheme where it pointed, and keeps nothing of the browser’s own page (F167)', async () => {
      await withContext('refused', async (context) => {
        // Chrome refuses these redirects by itself and tells the driver
        // nothing of them; Firefox shows its error page under the address.
        // Either way the capture names the redirect and where it pointed,
        // and Kage's chain check refuses the scheme.
        for (const target of [
          'file:///etc/passwd',
          'data:text/html,<b>x</b>',
          'javascript:alert(1)',
        ]) {
          const start = named(`/guard/redirect?to=${encodeURIComponent(target)}`);
          const refused = await go(context, start, { capture: DOM });
          expect(refused, target).toMatchObject({ status: null, dom_html: null, title: null });
          const last = refused.redirects.at(-1);
          expect(last, target).toMatchObject({ url: start, status: 302 });
          expect(last?.location?.split(':')[0], target).toBe(target.split(':')[0]);
          expect(refused.final_url.split(':')[0], target).toBe(target.split(':')[0]);
        }

        // A page whose meta refresh sends the tab where nothing answers
        // (the test proxy refuses every tunnel): no page of the site, and
        // where the tab was sent, not a page of the browser's own.
        const gone = 'https://gone.kage.test/away';
        const moved = await go(context, named(`/guard/meta?to=${encodeURIComponent(gone)}`), {
          capture: DOM,
          dwell_ms: 1500,
          behavior: { seed: SEEDS.first, mode: 'still' },
        });
        expect(moved).toMatchObject({ final_url: gone, status: null, dom_html: null, title: null });
        expect(moved.error?.code).toBe('navigation_failed');
      });
    });

    it('names every document the tab asked for, and no address a script only wrote (F53)', async () => {
      const to = (how: string, next: string) => `/guard/${how}?to=${encodeURIComponent(next)}`;
      const still = { seed: SEEDS.first, mode: 'still' as const };
      await withContext('documents', async (context) => {
        // A script, a meta refresh and a redirect send the tab on in turn:
        // the browser asked for each page, and no redirect names the first two.
        const third = to('redirect', named('/landing'));
        const second = to('meta', named(third));
        const first = to('script', named(second));
        const moved = await go(context, named(first), {
          capture: DOM,
          dwell_ms: 3000,
          behavior: still,
        });
        expect(moved.final_url, JSON.stringify(moved.documents)).toBe(named('/landing'));
        expect(moved.documents).toEqual([
          named(first),
          named(second),
          named(third),
          named('/landing'),
        ]);
        expect(moved.documents_truncated).toBe(false);
        expect(moved.redirects.map((hop) => hop.url)).toEqual([named(third)]);

        // `history.pushState` writes an address into the bar and asks the
        // site for nothing.
        const pushed = await go(context, named('/pushes'), { capture: DOM });
        expect(pushed.final_url).toBe(named('/pushes/private?view=2'));
        expect(pushed.documents).toEqual([named('/pushes')]);
        expect(pushed.documents_truncated).toBe(false);

        // An address the page breaks off by going on to another one never
        // answered, and only the list says so.
        const off = await go(context, named('/breaks-off'), {
          capture: DOM,
          wait: { until: 'load', extra_ms: 2500 },
        });
        expect(off.final_url).toBe(named('/landing'));
        expect(off.documents).toEqual([
          named('/breaks-off'),
          named('/slow?ms=20000'),
          named('/landing'),
        ]);
        expect(off.documents_unanswered).toEqual([1]);
        expect(off.unanswered_url).toBeNull();

        // An app is no site: the tab stays, and Chrome alone announces a
        // document there. The page has loaded by then: sent there before,
        // it never has a `load`, in either browser (F290).
        for (const app of ['zoommtg://join.example/join?confno=1', 'mailto:someone@shop.example']) {
          const opens = named(`/leaves?to=${encodeURIComponent(app)}`);
          const stayed = await go(context, opens, {
            capture: DOM,
            wait: { until: 'load', extra_ms: 1500 },
          });
          expect(stayed, app).toMatchObject({ final_url: opens, status: 200, error: null });
          expect(stayed.dom_html, app).toContain('Here for a moment');
          expect(stayed.documents, app).toEqual([opens]);
          expect(stayed.documents_unanswered, app).toEqual([]);
        }

        // Nor where a flow clicks such a link.
        const holds = named(to('link', 'zoommtg://join.example/join?confno=1'));
        const clicked = await flow(context, {
          timeout_ms: 30_000,
          actions: [
            { action: 'goto', url: holds },
            { action: 'click', selector: 'a.next' },
            { action: 'wait_for', ms: 500 },
          ],
        });
        expect(clicked.final.result).toMatchObject({ final_url: holds, documents: [holds] });

        // An entry by a link of the open page: the documents begin with
        // the click.
        const target = named('/landing');
        const entered = await follow(context, named(to('link', target)), target, {
          capture: DOM,
          behavior: { seed: SEEDS.first, scroll_depth: 0, wander: false },
        });
        expect(entered.behavior?.entry?.outcome, JSON.stringify(entered.behavior?.entry)).toBe(
          'arrived',
        );
        expect(entered.documents).toEqual([target]);

        // No link there leads to the target, which is typed then: the page
        // the entry looked at is none the visit went through either.
        const typed = await follow(context, holds, target, {
          capture: DOM,
          behavior: { seed: SEEDS.first, scroll_depth: 0, wander: false },
        });
        expect(typed.behavior?.entry?.outcome).toBe('fell_back');
        expect(typed.documents).toEqual([target]);

        // A page that goes back to the one an earlier request left in the
        // tab: what the tab shows is the last document, whether the browser
        // kept it or asks for it again.
        await go(context, target, { tab: 'back' });
        const back = await go(context, named('/goes-back'), {
          tab: 'back',
          capture: DOM,
          wait: { until: 'load', extra_ms: 2000 },
        });
        expect(back.final_url).toBe(target);
        expect(back.documents).toEqual([named('/goes-back'), target]);

        // An entry by a page the tab holds: where the browser kept nothing
        // of it, going back asks the site for the address a script wrote
        // there, and the result names it. Only the browser knows that it did.
        const wrote = named('/pushes/private?view=2');
        const asked = async () =>
          (await site.requests()).filter((request) => request.path.startsWith('/pushes/private'))
            .length;
        await go(context, named('/pushes?unkept'), { tab: 'wrote' });
        await go(context, named('/landing?between'), { tab: 'wrote' });
        const before = await asked();
        const over = await go(context, target, {
          tab: 'wrote',
          capture: DOM,
          behavior: {
            seed: SEEDS.first,
            scroll_depth: 0,
            wander: false,
            entry: { from_url: wrote, max_backs: 1 },
          },
        });
        expect(over.behavior?.entry?.outcome, JSON.stringify(over.behavior?.entry)).toBe('arrived');
        expect((await asked()) - before).toBe(1);
        expect(over.documents).toEqual([wrote, target]);

        // An entry that ends before its click: the result names what going
        // back asked for, however slowly it comes.
        const slow = named('/slow?ms=3000&unkept');
        await go(context, slow, { tab: 'late' });
        await go(context, target, { tab: 'late' });
        const late = await go(context, named('/landing?late'), {
          tab: 'late',
          capture: DOM,
          timeout_ms: 2000,
          behavior: {
            seed: SEEDS.first,
            scroll_depth: 0,
            wander: false,
            entry: { from_url: slow, max_backs: 1 },
          },
        });
        expect(late.error?.code, JSON.stringify(late.error)).toBe('timeout');
        expect(late.documents).toEqual([slow]);
      });
    });

    /** What `/asks-app` heard of the hand. */
    const heardBy = (result: PageResult | null | undefined) =>
      /<p id="heard"[^>]*>([^<]*)</.exec(result?.dom_html ?? '')?.[1]?.trim();

    it.runIf(subject.name === 'chromium')(
      'fails a step whose input Chrome’s question whether to open an app kept from the page (F413)',
      async () => {
        const asked = [
          { action: 'goto', url: secure('/landing') },
          { action: 'goto', url: secure('/asks-app') },
          { action: 'click', selector: '#app' },
          { action: 'wait_for', ms: 2500 },
        ] as const;
        const lost: readonly FlowAction[] = [
          { action: 'click', selector: '#q' },
          { action: 'click', selector: '#own' },
          { action: 'click', selector: '#other' },
          { action: 'click', selector: '#far' },
          { action: 'hover', selector: '#q' },
          { action: 'type', selector: '#q', text: 'hello' },
          { action: 'select', selector: '#s', value: '3' },
          { action: 'press', key: 'Tab' },
          { action: 'scroll', depth: 0.5 },
          { action: 'back', timeout_ms: 5000 },
          { action: 'click', selector: '#q', human: false },
          { action: 'hover', selector: '#q', human: false },
          { action: 'press', key: 'Tab', human: false },
          { action: 'scroll', depth: 0.5, human: false },
        ];
        await withContext('asks-app', async (context) => {
          for (const step of lost) {
            const what = JSON.stringify(step);
            const { steps, final } = await flow(context, {
              capture: DOM,
              actions: [...asked, step],
            });
            expect(
              steps.map(({ ok }) => ok),
              what,
            ).toEqual([true, true, true, true, false]);
            expect(steps[4]?.error, what).toContain('whether to open an app');
            // The press on the link, and nothing after it: the question is not closed either.
            expect(heardBy(final.result), what).toBe('pointerdown');
          }

          // The driver fills and chooses without any input. The next page is behind the question too.
          const { steps } = await flow(context, {
            actions: [
              ...asked,
              { action: 'type', selector: '#q', text: 'hello', human: false },
              { action: 'select', selector: '#s', value: '3', human: false },
              { action: 'goto', url: secure('/asks-app?next') },
              { action: 'click', selector: '#q' },
            ],
          });
          expect(steps.slice(0, -1).filter(({ ok }) => !ok)).toEqual([]);
          expect(steps).toHaveLength(8);
          expect(steps[7]?.error).toContain('whether to open an app');

          // A new flow is not.
          const anew = await flow(context, {
            capture: DOM,
            actions: [
              { action: 'goto', url: secure('/asks-app') },
              { action: 'press', key: 'Tab' },
            ],
          });
          expect(anew.final.ok).toBe(true);
          expect(heardBy(anew.final.result)).toBe('keydown:Tab keyup:Tab');
        });
      },
      400_000,
    );

    it.runIf(subject.name === 'chromium')(
      'fails such a step after a frame of the page opened the app’s link too (F474)',
      async () => {
        await withContext('frame-asks-app', async (context) => {
          for (const frame of ['#own-link', '#other-link']) {
            const { steps, final } = await flow(context, {
              capture: DOM,
              actions: [
                { action: 'goto', url: secure('/asks-app') },
                { action: 'click', selector: frame },
                { action: 'wait_for', ms: 2500 },
                { action: 'click', selector: '#q' },
              ],
            });
            expect(
              steps.map(({ ok }) => ok),
              frame,
            ).toEqual([true, true, true, false]);
            expect(steps[3]?.error, frame).toContain('whether to open an app');
            expect(heardBy(final.result), frame).toBe('');
          }
        });
      },
      120_000,
    );

    it('fails no step for an app’s link where nothing is in front of the page (F413)', async () => {
      await withContext('asked-app', async (context) => {
        const actions: FlowAction[] = [
          { action: 'goto', url: secure('/asks-app') },
          { action: 'click', selector: '#app' },
          { action: 'wait_for', ms: 1500 },
          { action: 'press', key: 'Escape' },
          { action: 'extract', capture: DOM },
          { action: 'hover', selector: '#off' },
          { action: 'click', selector: '#own' },
          // Its frame is gone with the press, and the count of it.
          { action: 'click', selector: '#going' },
          // Another site's, which the page hides for it.
          { action: 'click', selector: '#hides' },
          { action: 'click', selector: '#other' },
          { action: 'click', selector: '#other' },
          { action: 'press', key: 'Tab' },
          { action: 'hover', selector: '#q' },
          { action: 'hover', selector: '#q' },
          { action: 'type', selector: '#q', text: 'hello' },
          { action: 'select', selector: '#s', value: '3' },
          { action: 'press', key: 'ArrowUp' },
          { action: 'click', selector: '#far' },
          // Its time is over before the wheel turns.
          { action: 'scroll', depth: 0, human: false },
          { action: 'scroll', depth: 0.9, timeout_ms: 1500 },
          { action: 'scroll', depth: 1 },
          { action: 'scroll', depth: 0, human: false },
          { action: 'goto', url: secure('/asks-app?next') },
          { action: 'scroll', depth: 0.3 },
          { action: 'click', selector: '#q', human: false },
          { action: 'press', key: 'Tab', human: false },
          { action: 'hover', selector: '#off', human: false },
          { action: 'back' },
        ];
        const { steps } = await flow(context, { timeout_ms: 170_000, actions });
        expect(steps.filter(({ ok }) => !ok)).toEqual([]);
        expect(steps).toHaveLength(actions.length);
        // Chrome's question was there, and went with the key: the page hears only its end.
        expect(heardBy(steps[4]?.capture)).toBe(
          subject.name === 'chromium'
            ? 'pointerdown keyup:Escape'
            : 'pointerdown keydown:Escape keyup:Escape',
        );
      });
    }, 200_000);

    it('gives a page as it is that sent its tab to an app by a redirect, before its load too (F689, F690)', async () => {
      await withContext('app-by-redirect', async (context) => {
        for (const app of [
          'mailto:someone@shop.example',
          'tel:+4930123',
          'zoommtg://join.example/join?confno=1',
        ]) {
          const hop = `/guard/redirect?to=${encodeURIComponent(app)}`;
          for (const [address, extra_ms] of [
            [named(`/leaves?to=${encodeURIComponent(hop)}`), 1500],
            [named(`/opens-app?to=${encodeURIComponent(hop)}`), 0],
            [named(`/opens-app?at-once&to=${encodeURIComponent(hop)}`), 0],
          ] as const) {
            const page = await go(context, address, {
              capture: DOM,
              wait: { until: 'load', extra_ms },
              timeout_ms: 20_000,
            });
            measured('an app by a redirect', {
              address,
              status: page.status,
              error: page.error,
              redirects: page.redirects,
              documents: page.documents,
              timing: page.timing,
            });
            expect(page, address).toMatchObject({
              final_url: address,
              status: 200,
              redirects: [],
              unanswered_url: null,
              error: null,
            });
            expect(page.dom_html, address).toContain('<h1>');
            expect(page.timing.total_ms, address).toBeLessThan(12_000);
          }
        }
        // Behind another redirect too: Chrome's driver tells of the first alone.
        const twice = `/guard/redirect?to=${encodeURIComponent(
          named(`/guard/redirect?to=${encodeURIComponent('tel:+4930123')}`),
        )}`;
        // A flow's `goto` to such a page ends as well, and the flow goes on
        // there. (For a `mailto:`, by a redirect or not, Firefox asks which
        // program to open, in front of the page.)
        const opens = named(`/opens-app?at-once&to=${encodeURIComponent(twice)}`);
        expect(await go(context, opens, { capture: DOM, timeout_ms: 20_000 })).toMatchObject({
          final_url: opens,
          status: 200,
          redirects: [],
          unanswered_url: null,
          error: null,
        });
        const { steps, final } = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: opens, timeout_ms: 20_000 },
            { action: 'wait_for', selector: '#late', timeout_ms: 5000 },
          ],
        });
        measured('a flow to an app by a redirect', { steps, final: final.result.redirects });
        expect(steps.map((step) => step.error)).toEqual([null, null]);
        expect(final.result).toMatchObject({
          final_url: opens,
          status: 200,
          redirects: [],
          unanswered_url: null,
        });
        // A typed address that leads there has no page: Kage is told where it pointed.
        const typed = named(`/guard/redirect?to=${encodeURIComponent('tel:+4930123')}`);
        const nowhere = await go(context, typed, { timeout_ms: 8000 });
        expect(nowhere.error).not.toBeNull();
        expect(nowhere.redirects).toEqual([{ url: typed, status: 302, location: 'tel:+4930123' }]);
      });
    }, 200_000);

    it('takes a page that opened an app’s link before its load for loaded, which no browser ever says (F290)', async () => {
      const app = 'zoommtg://join.example/join?confno=1';
      const opens = (more = '', to = app) =>
        named(`/opens-app?to=${encodeURIComponent(to)}${more}`);
      const patient = { capture: DOM, timeout_ms: 20_000 };
      await withContext('app-links', async (context) => {
        // The image that held the load back came too, in both browsers.
        for (const to of [app, 'tel:+4930123', 'mailto:someone@shop.example']) {
          const opened = await go(context, opens('', to), patient);
          expect(opened, to).toMatchObject({
            final_url: opens('', to),
            status: 200,
            error: null,
            documents: [opens('', to)],
          });
          expect(opened.dom_html, to).toContain('all came');
          expect(opened.timing.load_ms, to).toBeNull();
        }

        // Before the page is parsed: Chrome stops there and then, and never
        // says that it was parsed; Firefox reads all of it.
        for (const until of ['load', 'domcontentloaded'] as const) {
          const cut = await go(context, opens('&at-once'), { ...patient, wait: { until } });
          expect(cut, until).toMatchObject({ status: 200, error: null });
        }

        // The page goes on to a web page, as one does where no app opened:
        // that one is the result.
        const on = await go(
          context,
          opens(`&next=${encodeURIComponent(named('/landing'))}`),
          patient,
        );
        expect(on).toMatchObject({ final_url: named('/landing'), status: 200, error: null });
        expect(on.timing.load_ms).not.toBeNull();

        // A frame's link takes the page nothing, and a page that is only
        // slow is waited for: both have their `load`. So has one that asked
        // for nothing for a while first: the driver goes on calling it idle.
        // And so has one whose service worker holds an image back, of which
        // Firefox's driver tells nothing until the worker answers.
        for (const slow of [
          opens('&frame&late=5000'),
          named('/opens-app?late=5000'),
          named('/opens-app?late=5000&busy=900'),
          secure('/opens-app?worker=5000'),
        ]) {
          const waited = await go(context, slow, patient);
          expect(waited, slow).toMatchObject({ status: 200, error: null });
          expect(waited.dom_html, slow).toContain('all came');
          expect(waited.timing.load_ms, slow).toBeGreaterThan(4500);
        }

        // Come to by a link, and by a step of a flow, which goes on there.
        const links = named(`/guard/link?to=${encodeURIComponent(opens())}`);
        const entered = await follow(context, links, opens(), {
          ...patient,
          behavior: { seed: SEEDS.first, scroll_depth: 0, wander: false },
        });
        expect(entered.behavior?.entry?.outcome, JSON.stringify(entered.error)).toBe('arrived');
        expect(entered).toMatchObject({ final_url: opens(), status: 200, error: null });
        const walked = await flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: opens(), timeout_ms: 15_000 },
            { action: 'wait_for', url: '**/opens-app?**', timeout_ms: 10_000 },
            { action: 'goto', url: named('/landing'), timeout_ms: 15_000 },
          ],
        });
        expect(
          walked.steps.map((step) => step.ok),
          JSON.stringify(walked.steps),
        ).toEqual([true, true, true]);
        expect(walked.final.result.final_url).toBe(named('/landing'));
      });
    });

    it('gives a 4xx that is a file to the browser as the site’s answer, and an empty one as any other (F704)', async () => {
      const at = (status: number, more: string) => named(`/status/file?status=${status}${more}`);
      const words = (status: number) =>
        `the browser saves no file that came with an error (${status})`;
      await withContext('error-files', async (context) => {
        const visit = async (url: string) => {
          const result = await go(context, url, { capture: DOM, timeout_ms: 20_000 });
          measured('an error answer that is a file', {
            url,
            status: result.status,
            error: result.error,
            timing: result.timing,
          });
          expect(result, url).toMatchObject({ dom_html: null, raw_body: null, download: null });
          return result;
        };
        const none = [{ what: 'dom_html', reason: 'no_document' }];
        for (const [status, by] of [
          [404, 'name'],
          [404, 'type'],
          [404, 'name&chunked'],
          [403, 'name'],
          [429, 'type'],
        ] as const) {
          const there = at(status, `&by=${by}`);
          const answered = {
            final_url: there,
            status,
            error: { code: 'navigation_failed', message: words(status), net_error: null },
            missing: none,
          };
          expect(await visit(there), there).toMatchObject(answered);
          // By a redirect too, and as a step of a flow.
          const hop = named(`/guard/redirect?to=${encodeURIComponent(there)}`);
          expect(await visit(hop), hop).toMatchObject(answered);
          const { steps, final } = await flow(context, {
            capture: DOM,
            timeout_ms: 40_000,
            actions: [
              { action: 'goto', url: named('/landing') },
              { action: 'goto', url: hop, timeout_ms: 20_000 },
            ],
          });
          expect(steps.at(-1), there).toMatchObject({
            ok: false,
            error: `navigation_failed: ${words(status)}`,
          });
          expect(final.result, there).toMatchObject(answered);
        }
        // An empty one may be a proxy's; one of a server error is as ever.
        for (const other of [
          at(404, '&by=type&empty'),
          at(404, '&by=type&empty&chunked'),
          at(404, '&by=type&chunked'),
          at(500, '&by=type'),
        ]) {
          const { error, missing } = await visit(other);
          expect(error, other).not.toBeNull();
          expect(error?.message, other).not.toContain('saves no file');
          expect(missing, other).toEqual([]);
        }
        const saved = await go(context, at(200, '&by=type'), { capture: DOM });
        expect(saved).toMatchObject({ status: 200, raw_body: { data: 'gone' } });
        expect(saved.download).not.toBeNull();
      });
    }, 200_000);

    it('refuses what no browser takes for a selector and nothing it takes, and asks no site for it (F701)', async () => {
      const { taken, refused, taken_by_chromium: chrome, taken_by_firefox: firefox } = SELECTORS;
      const [own, foreign] = subject.name === 'chromium' ? [chrome, firefox] : [firefox, chrome];
      const all = [...taken, ...own, ...refused, ...foreign];
      const wrong = new Set([...refused, ...foreign]);
      await withContext('selectors', async (context) => {
        await site.reset();
        const page = named('/landing?selectors');
        for (let from = 0; from < all.length; from += 40) {
          // The last one is none, so that no flow begins.
          const some = [...all.slice(from, from + 40), '//h1'];
          const said = await flow(context, {
            timeout_ms: 20_000,
            actions: [
              { action: 'goto', url: page },
              ...some.map((selector) => ({ action: 'wait_for' as const, selector })),
            ],
          }).then(
            () => '',
            (thrown: unknown) => String(thrown),
          );
          const called = some.filter((_, index) => said.includes(`actions[${index + 1}].selector`));
          expect(called).toEqual(some.filter((selector) => wrong.has(selector)));
        }
        await expect(
          go(context, page, { wait: { until: 'load', selector: 'text=Landing' } }),
        ).rejects.toMatchObject({
          code: 'invalid_request',
          message: 'wait.selector: the browser takes "text=Landing" for no CSS selector',
        });
        expect(await askedFor('/landing')).toEqual([]);
        // What Firefox's driver cannot read itself.
        for (const selector of [':is(body', '*|body', 'body']) {
          const found = await go(context, page, { wait: { until: 'load', selector } });
          expect(found.error, selector).toBeNull();
        }
        const missed = await go(context, page, {
          wait: { until: 'load', selector: '*|nothing' },
          timeout_ms: 3000,
        });
        expect(missed.error?.code).toBe('timeout');
      });
    }, 120_000);

    it('names a redirect whose Location does not parse, or the browser’s own refusal of it (F242)', async () => {
      await withContext('unparsed', async (context) => {
        // Locations no browser follows (QA round four, guard-02). Firefox
        // names the redirect and where it pointed; Chrome refuses it before
        // its debugger hears the answer, and only its error says what it
        // was. Kage's chain check refuses either as a hop that is no URL:
        // `ssrf_denied`, as at level 0.
        for (const target of [
          'http://qa.kage.test:99999/x',
          'http://[zz]/x',
          'http://:8091/x',
          'http://%zz/x',
        ]) {
          const start = named(`/guard/redirect?to=${encodeURIComponent(target)}`);
          const refused = await go(context, start, { capture: DOM, timeout_ms: 15_000 });
          expect(refused, target).toMatchObject({ status: null, dom_html: null, title: null });
          expect(refused.error?.code, target).toBe('navigation_failed');
          if (subject.netErrors.invalidRedirect === null) {
            expect(refused.redirects, target).toEqual([
              { url: start, status: 302, location: target },
            ]);
            expect(refused.final_url, target).toBe(target);
          } else {
            expect(refused.error?.net_error, target).toBe(subject.netErrors.invalidRedirect);
            expect(refused.redirects, target).toEqual([]);
            expect(refused.final_url, target).toBe(start);
          }
        }
      });
    });

    it('ends at the browser’s own page for an empty error answer, keeps none of it, and says what status it saw where it saw one (F189)', async () => {
      await withContext('replaced', async (context) => {
        // The bytes a provider's proxy answers a plain request for a
        // target it will not carry with: Firefox shows its own page and
        // never fires `load`, Chrome fails the load. Neither waits for
        // the timeout, and nothing of the browser's page is the site's.
        const started = Date.now();
        const replaced = await go(context, named('/status/empty-403'), {
          capture: DOM,
          timeout_ms: 20_000,
        });
        expect(Date.now() - started).toBeLessThan(8_000);
        expect(replaced).toMatchObject({
          final_url: named('/status/empty-403'),
          headers: [],
          title: null,
          dom_html: null,
          raw_body: null,
        });
        expect(replaced.error?.code).toBe('navigation_failed');
        // Both browsers saw the answer before they replaced it: Firefox's
        // driver says its status, Chrome's debugger (F204).
        expect(replaced.status).toBe(403);
      });
    });

    it('takes an empty error answer for whole, however it says that it is empty (F658)', async () => {
      await withContext('empty-errors', async (context) => {
        for (const status of [403, 404, 500]) {
          for (const by of ['length', 'chunks']) {
            const at = named(`/status/empty?status=${status}&by=${by}`);
            const started = Date.now();
            const empty = await go(context, at, { capture: DOM, timeout_ms: 20_000 });
            expect(Date.now() - started, at).toBeLessThan(8_000);
            expect(empty, at).toMatchObject({
              final_url: at,
              status,
              headers: [],
              title: null,
              dom_html: null,
              raw_body: null,
              error: { code: 'navigation_failed' },
            });
            // By these words Kage tells a page that broke off.
            expect(empty.error?.message, at).not.toContain('broke off');
          }
        }
        // A click's as a typed one's.
        const to = '/status/empty?status=404&by=length';
        const from = named(`/onward?to=${encodeURIComponent(to)}`);
        const clicked = await follow(context, from, named(to), {
          capture: DOM,
          timeout_ms: 30_000,
        });
        const said = JSON.stringify(clicked);
        expect(clicked, said).toMatchObject({
          final_url: named(to),
          status: 404,
          headers: [],
          dom_html: null,
          error: { code: 'navigation_failed' },
          behavior: { entry: { outcome: 'arrived' } },
        });
        expect(clicked.error?.message, said).not.toContain('broke off');
        expect(clicked.timing.total_ms, said).toBeLessThan(8_000);
      });
    });

    it('takes an error answer that promised a page and sent none for one that broke off (F658)', async () => {
      await withContext('unkept-errors', async (context) => {
        for (const status of [404, 500]) {
          const at = named(`/half?by=head&status=${status}`);
          const half = await go(context, at, { capture: DOM, timeout_ms: 20_000 });
          expect(half, at).toMatchObject({
            final_url: at,
            status,
            dom_html: null,
            error: { code: 'navigation_failed' },
          });
          // Chrome has one name for this and for an empty answer.
          expect(half.error?.message, at).toContain(
            subject.name === 'firefox' ? 'broke off' : 'ERR_HTTP_RESPONSE_CODE_FAILURE',
          );
        }
      });
    });

    it('ends at once where a page sent the tab on before its load and nothing answered there (F200)', async () => {
      await withContext('sent-on', async (context) => {
        // How Kage's forwarder refuses a plain request to an address the
        // guard refuses: the connection closes, no answer comes. A script
        // or a form that sends the tab there before the page's `load`
        // leaves Firefox on its own page, which fires no `load` either.
        const refused = `http://${REFUSED_HOST}/secret`;
        for (const road of ['script', 'form']) {
          const started = Date.now();
          const sent = await go(
            context,
            named(`/guard/${road}?to=${encodeURIComponent(refused)}`),
            {
              capture: DOM,
              timeout_ms: 20_000,
            },
          );
          expect(Date.now() - started, road).toBeLessThan(8_000);
          expect(sent, road).toMatchObject({
            final_url: refused,
            status: null,
            dom_html: null,
            title: null,
          });
          expect(sent.error?.code, road).toBe('navigation_failed');
          // The tab was sent there, and nothing answered (F53).
          expect(sent.documents.at(-1), road).toBe(refused);
          expect(sent.documents_unanswered, road).toEqual([1]);
        }
        const start = named(`/guard/redirect?to=${encodeURIComponent(refused)}`);
        const led = await go(context, start, { capture: DOM, timeout_ms: 20_000 });
        expect(led).toMatchObject({ final_url: refused, status: null });
        expect(led.documents).toEqual([start, refused]);
        expect(led.documents_unanswered).toEqual([1]);
      });
    });

    /**
     * The site is asked for `/hangup` no more, past Chrome's first two tries
     * of its own: 1 s, and 5 s after that. Nor was a stop given up, which
     * costs the request a second and its tab.
     */
    const silence = async () => {
      // A request still on its way is the request's own.
      await sleep(300);
      const asked = (await askedFor('/hangup')).length;
      expect(asked).toBeGreaterThan(0);
      await sleep(7_500);
      expect(await askedFor('/hangup')).toHaveLength(asked);
      expect(warnings.filter((message) => message.includes('could not be stopped'))).toEqual([]);
    };

    it('asks a site for nothing more once a load has failed, however long the tab stays (F261)', async () => {
      await withContext('hangup', async (context) => {
        await site.reset();
        // The site closes the connection without an answer. Each browser
        // tries such a load a few times within milliseconds and then shows
        // its own page, which Chrome would load again by itself 1 s, 5 s,
        // 30 s and 60 s later and so on.
        const failed = await go(context, named('/hangup'));
        // Firefox names a reset, which over plain http may be its proxy's.
        expect(failed.error?.code).toBe(
          subject.name === 'chromium' ? 'navigation_failed' : 'proxy_failed',
        );
        await silence();
        // The context is as good as before for the next page.
        expect(await go(context, named('/landing'))).toMatchObject({ status: 200, error: null });
      });
    });

    it('asks a site for nothing more once a tab that showed the browser’s own page failed again (F261)', async () => {
      await withContext('hangup-again', async (context) => {
        await site.reset();
        // A crawl's tab is kept: its second failure finds Chrome's page for
        // the first, whose address is the same.
        for (const page of ['first', 'second']) {
          const failed = await go(context, named(`/hangup?page=${page}`), { tab: 'job' });
          expect(failed.error).not.toBeNull();
        }
        await silence();
        // So does a self-test's second try of its last page.
        await context.selftest(
          {
            expected: {
              claimed_os: subject.claimedOs,
              browser_major: subject.browserMajor,
              timezone: 'Europe/Berlin',
              languages: LANGUAGES,
            },
            pages: [{ id: 'gone', url: named('/hangup?page=selftest'), kind: 'generic' }],
            timeout_ms: 20_000,
          },
          env,
        );
        await silence();
      });
    });

    // Firefox asks for nothing again once it shows its own page.
    it.skipIf(subject.name !== 'chromium')(
      'stops Chrome’s own next try of a load that failed with the request it meets (F261)',
      async () => {
        await withContext('hangup-tries', async (context) => {
          await site.reset();
          // The first three requests, which are one load of Chrome's, fail at
          // once; its own next one, 1 s later, hangs past the flow's time,
          // though not for the 10 s a young load has. The flow's end meets
          // that.
          const tried = await flow(context, {
            timeout_ms: 8000,
            actions: [
              {
                action: 'goto',
                url: named(`/leaves?to=${encodeURIComponent('/hangup?quick=3&ms=8500')}`),
              },
              { action: 'wait_for', ms: 3500 },
            ],
          });
          expect(tried.steps.map((step) => step.ok)).toEqual([true, true]);
          expect(await askedFor('/hangup')).toHaveLength(4);
          // Past when the site hangs up, and the next tries after that.
          await sleep(14_000);
          expect(await askedFor('/hangup')).toHaveLength(4);

          // One that failed as the load did leaves Chrome's page of the
          // load in place, and the next comes 5 s later.
          await site.reset();
          const over = await flow(context, {
            timeout_ms: 20_000,
            actions: [
              { action: 'goto', url: named(`/leaves?to=${encodeURIComponent('/hangup?as=over')}`) },
              { action: 'wait_for', ms: 3500 },
            ],
          });
          expect(over.steps.map((step) => step.ok)).toEqual([true, true]);
          // Two loads of Chrome's, of three requests each.
          expect(await askedFor('/hangup')).toHaveLength(6);
          await silence();
        });
      },
    );

    it('asks a site for nothing more once its time ran out, though the site then closes the connection (F261)', async () => {
      await withContext('hangup-late', async (context) => {
        await site.reset();
        // The site closes the connection long after the request was over: a
        // tab that went on waiting would ask again then. A typed load that
        // ran out of its request's time is stopped with the request.
        const typed = await go(context, named('/hangup?ms=8000&as=typed'), { timeout_ms: 1500 });
        expect(typed.error?.code).toBe('timeout');
        expect(typed.unanswered_url).toBe(named('/hangup?ms=8000&as=typed'));
        await sleep(8000);
        expect(await askedFor('/hangup')).toEqual(['/hangup?ms=8000&as=typed']);

        // Where a click sent the tab has 10 s from when it was asked: the
        // flow's last page waits for it in both browsers (F235), and it is
        // stopped as the flow ends, before the site hangs up.
        const clicked = await flow(context, {
          timeout_ms: 30_000,
          actions: [
            {
              action: 'goto',
              url: named(`/onward?to=${encodeURIComponent('/hangup?ms=14000&as=clicked')}`),
            },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
          ],
        });
        expect(clicked.final.result.unanswered_url).toBe(named('/hangup?ms=14000&as=clicked'));
        await sleep(15_000);
        expect(await askedFor('/hangup')).toEqual([
          '/hangup?ms=8000&as=typed',
          '/hangup?ms=14000&as=clicked',
        ]);
        expect(await go(context, named('/landing'))).toMatchObject({ status: 200, error: null });
      });
    });

    it('lets no page come after its request that was answered and never shown, and leaves one alone that was (F261)', async () => {
      await withContext('answered', async (context) => {
        for (const shown of [false, true]) {
          await site.reset();
          // Firefox's driver tells the protocol of an answer only once the
          // whole page is there: its request waits for that no longer than
          // its own time (F276).
          const rest = Date.now() + 17_000;
          // One that is shown is never silent, or a change of the machine's
          // network ends it, and has the time to be shown (F465).
          const address = named(`/slow/body?ms=17000${shown ? '&shown&drips' : ''}`);
          const load = await go(context, address, { timeout_ms: shown ? 5000 : 1000 });
          expect(load.error?.code).toBe('timeout');
          expect(Date.now()).toBeLessThan(rest);
          await sleep(rest + 3000 - Date.now());
          // What the page asks for at its end.
          expect(await askedFor('/api/time'), String(shown)).toHaveLength(shown ? 1 : 0);
        }
      });
    });

    it('lets no page come after its flow that was answered and never shown (F261)', async () => {
      await withContext('answered-flow', async (context) => {
        // The flow's last look finds the page before in the tab, or none.
        const slow = '/slow/body?ms=19000';
        const cases = [
          { before: ['/landing'], last: slow },
          { before: [], last: `/guard/redirect?to=${encodeURIComponent(`${slow}#part`)}` },
        ];
        for (const { before, last } of cases) {
          await site.reset();
          const rest = Date.now() + 20_000;
          const run = await flow(context, {
            timeout_ms: 18_000,
            actions: [
              ...before.map((path) => ({ action: 'goto' as const, url: named(path) })),
              { action: 'goto', url: named(last), timeout_ms: 1000 },
            ],
          });
          expect(run.final.ok).toBe(false);
          expect(Date.now()).toBeLessThan(rest);
          await sleep(rest + 3000 - Date.now());
          expect(await askedFor('/api/time'), last).toEqual([]);
        }
      });
    });

    it('lets a form the last step of a flow submitted be answered after the flow, and keeps its cookie (F261)', async () => {
      const cases = [
        // Firefox's flow ends at once, Chrome's waits for the answer.
        { ms: 2000, timeout_ms: 30_000 },
        // Either flow's own end comes first.
        { ms: 8000, timeout_ms: 8000 },
      ];
      for (const { ms, timeout_ms } of cases) {
        await withContext(`submit-${String(ms)}`, async (context) => {
          await site.reset();
          const run = await flow(context, {
            timeout_ms,
            actions: [
              { action: 'goto', url: named(`/submit?ms=${String(ms)}`) },
              { action: 'click', selector: '#submit', timeout_ms: 8000 },
            ],
          });
          expect(run.final.ok).toBe(true);
          const ends = async () =>
            (await site.reports())
              .filter((report) => report['page'] === 'submit')
              .map((report) => report['what']);
          for (let waited = 0; waited < 12_000 && (await ends()).length === 0; waited += 200) {
            await sleep(200);
          }
          expect(await ends()).toEqual(['answered']);
          // The browser has read the answer by now.
          await sleep(2000);
          expect((await go(context, named('/landing'))).status).toBe(200);
          const cookies = (await lastRequest('/landing'))?.headers.find(
            ([name]) => name.toLowerCase() === 'cookie',
          );
          expect(cookies?.[1]).toContain('submitted=yes');
        });
      }
    });

    it('stops nothing of the request after it for a load the one before left in the same tab (F261)', async () => {
      await withContext('left-young', async (context) => {
        await site.reset();
        const left = await go(
          context,
          named(`/leaves?to=${encodeURIComponent('/slow?ms=60000&left')}`),
          { tab: 'job', dwell_ms: 3000 },
        );
        expect(left.unanswered_url).toBe(named('/slow?ms=60000&left'));
        // It never answered: no file. The page that asked for it is still
        // shown; Chrome reads nothing of a page that waits for the next one,
        // and names it no second time.
        expect(left.documents_unanswered).toEqual([1]);
        const asked = [left.url, left.unanswered_url];
        expect([asked, [...asked, left.url]]).toContainEqual(left.documents);
        // Under way from before that load's time is over until after it, and
        // never silent, or a change of the machine's network ends it (F465).
        const next = await go(context, named('/slow/body?ms=12000&drips'), {
          tab: 'job',
          timeout_ms: 30_000,
        });
        expect(next).toMatchObject({ status: 200, error: null, title: 'Slow body' });
        expect(await askedFor('/slow')).toEqual([
          '/slow?ms=60000&left',
          '/slow/body?ms=12000&drips',
        ]);
      });
    });

    it('names the page the tab shows at the capture, though the page moved itself on while it was read (F201)', async () => {
      const visits: Partial<NavigateRequest>[] = [
        { dwell_ms: 3000 },
        {
          dwell_ms: 3000,
          behavior: { seed: SEEDS.first, mode: 'still' },
        },
        { dwell_ms: 3000, behavior: { seed: SEEDS.first, wander: true } },
      ];
      await withContext('moved-later', async (context) => {
        for (const [index, visit] of visits.entries()) {
          // A meta refresh one second in: during the rest, after the look
          // that waits for a challenge.
          const moved = await go(
            context,
            named(`/moves-later?s=1&to=${encodeURIComponent(named('/landing'))}`),
            { capture: DOM, ...visit },
          );
          expect(moved, `visit ${index}`).toMatchObject({
            final_url: named('/landing'),
            status: 200,
            title: 'Landing',
            error: null,
          });
          expect(moved.dom_html, `visit ${index}`).toContain('id="landing"');
        }
      });
    });

    it('reports a header as the line the site sent, the commas of a date and a list inside it (F190)', async () => {
      const result = await withContext('commas', (context) =>
        go(context, named('/headers/commas')),
      );
      const values = (name: string) =>
        result.headers.filter((header) => header.name === name).map((header) => header.value);
      expect(values('last-modified')).toEqual(['Tue, 03 Nov 2026 20:00:00 GMT']);
      expect(values('x-fixture-list')).toEqual(['one, two, three']);
      expect(values('date')).toHaveLength(1);
      expect(values('date')[0]).toMatch(/^[A-Z][a-z]{2}, \d{2} [A-Z][a-z]{2} \d{4} /);
    });

    it('lets nothing of a flow’s step that ran out of time reach the next request’s page (QA round four, input-01)', async () => {
      await withContext('stray-input', async (context) => {
        // A human select of option 150 of 300 with a budget far too short
        // for the walk, all of them with the same words: the step fails, and the flow ends.
        const run = await flow(context, {
          actions: [
            { action: 'goto', url: named('/input/keys?options=300&words=same') },
            { action: 'select', selector: '#s', value: 'option 150', timeout_ms: 3000 },
          ],
        });
        expect(run.final.ok).toBe(false);
        expect(run.steps.at(-1)).toMatchObject({
          action: 'select',
          ok: false,
          // The time it had, which the clock may cut by a millisecond.
          error: expect.stringMatching(/^select did not finish within \d+ ms$/) as string,
        });
        // The next request, right after, in a fresh tab of the same window:
        // a page whose input has the focus, so that a stray Enter would
        // submit its form. It hears nothing of the select.
        const next = await go(context, named('/input/keys?focus=1'), {
          capture: DOM,
          dwell_ms: 8000,
          behavior: { seed: SEEDS.first, mode: 'still' },
        });
        const counted = (id: string) =>
          new RegExp(`<pre id="${id}">(\\d+)</pre>`).exec(next.dom_html ?? '')?.[1] ?? null;
        expect({
          keys: counted('keys'),
          mouse: counted('mouse'),
          submitted: counted('sub'),
        }).toEqual({ keys: '0', mouse: '0', submitted: '0' });
      });
    });

    it('reports the field lines in the order the site sent them, a repeated name on lines of its own (browser-01, browser-04)', async () => {
      const result = await withContext('order', (context) => go(context, named('/headers/order')));
      const lines = result.headers.filter(
        (header) =>
          header.name.toLowerCase().startsWith('x-qa-') ||
          header.name.toLowerCase() === 'www-authenticate',
      );
      expect(lines.map((header) => [header.name.toLowerCase(), header.value])).toEqual([
        ['x-qa-zulu', '1'],
        ['x-qa-alpha', '2'],
        ['x-qa-mike', '3'],
        ['www-authenticate', 'Basic realm="a, b"'],
        ['www-authenticate', 'Bearer realm="x", error="invalid_token"'],
        ['x-qa-bravo', '4'],
      ]);
      // No value holds a line feed (RFC 9110 §5.5).
      expect(result.headers.filter((header) => /[\r\n]/.test(header.value))).toEqual([]);
    });

    it('keeps the kept page’s type where the site’s 304 names another (browser-03)', async () => {
      const address = named('/cached/retyped?id=parity');
      const value = (result: PageResult, name: string) =>
        result.headers.find((header) => header.name.toLowerCase() === name)?.value ?? null;
      const visits: PageResult[] = [];
      for (let visit = 0; visit < 3; visit += 1) {
        visits.push(
          await withContext('retyped', (context) => go(context, address, { capture: DOM })),
        );
      }
      for (const [index, result] of visits.entries()) {
        expect(result.status, `visit ${index}`).toBe(200);
        expect(value(result, 'content-type'), `visit ${index}`).toBe('text/html; charset=utf-8');
        expect(value(result, 'etag'), `visit ${index}`).toBe('"t1"');
        expect(result.dom_html, `visit ${index}`).toContain('id="kept"');
      }
      // A field the browser updates comes from the 304.
      expect(visits.map((result) => value(result, 'x-fixture'))).toEqual([
        'kept',
        'fresh',
        'fresh',
      ]);
    });

    it('reports a page the browser revalidated as the page it shows: the kept status and head (F178)', async () => {
      await site.reset();
      const address = named('/cached/revalidated?id=parity');
      const value = (result: PageResult, name: string) =>
        result.headers.find((header) => header.name === name)?.value ?? null;
      // The persona comes back in another context, as on another day: the
      // browser asks again with its validators, the site answers `304`,
      // and the tab shows the page it kept.
      const first = await withContext('revalidated', (context) => go(context, address));
      const again = await withContext('revalidated', (context) =>
        go(context, address, { capture: { ...DOM, raw: true } }),
      );
      const asked = (await site.requests()).filter(
        (request) => request.path === '/cached/revalidated?id=parity',
      );
      expect(asked).toHaveLength(2);
      expect(headerOf(asked[1], 'if-none-match')).toBe('"v1"');
      expect(again.dom_html).toContain('id="kept"');
      // And its body, as the site sent it once: Chrome's driver serves it
      // from the cache, the Firefox engine reads the browser's own entry
      // (QA round three, browser-05).
      expect(again.raw_body).toMatchObject({ encoding: 'utf8', truncated: false });
      expect(again.raw_body?.data).toContain('<h1 id="kept">Kept</h1>');
      // One answer for the one page, in both engines: the status and the
      // head of the response the tab shows, the kept one brought up to
      // date by the 304's fields.
      for (const [index, result] of [first, again].entries()) {
        expect(result.status, `visit ${index}`).toBe(200);
        expect(value(result, 'content-type'), `visit ${index}`).toBe('text/html; charset=utf-8');
        expect(value(result, 'x-fixture'), `visit ${index}`).toBe('kept');
        expect(value(result, 'etag'), `visit ${index}`).toBe('"v1"');
      }
      expect(value(again, 'set-cookie')).toBeNull();
      // The order of the lines: the first visit's as the site sent them
      // (HTTP/1, browser-04), and the revalidated page's as Firefox kept
      // them. Chrome's debugger announces that page in an order of its own
      // and quotes only the 304's lines from the wire, so its order is not
      // the site's (QA round four, b85-02).
      const names = (result: PageResult) =>
        result.headers.map((header) => header.name.toLowerCase());
      const before = (result: PageResult, first: string, second: string) =>
        names(result).indexOf(first) < names(result).indexOf(second);
      expect(before(first, 'etag', 'cache-control'), JSON.stringify(names(first))).toBe(true);
      if (subject.keptHeadsFile !== undefined) {
        expect(before(again, 'etag', 'cache-control'), JSON.stringify(names(again))).toBe(true);
      }
      // The same page sent gzipped: the browser keeps the encoded bytes
      // (Firefox's cache entry holds them as they came), and the body
      // reported is the page, decoded, in both engines.
      const gzipped = named('/cached/revalidated-gzip?id=parity');
      await withContext('revalidated', (context) => go(context, gzipped));
      const unpacked = await withContext('revalidated', (context) =>
        go(context, gzipped, { capture: { ...DOM, raw: true } }),
      );
      const askedGzip = (await site.requests()).filter(
        (request) => request.path === '/cached/revalidated-gzip?id=parity',
      );
      expect(askedGzip).toHaveLength(2);
      expect(headerOf(askedGzip[1], 'if-none-match')).toBe('"g1"');
      expect(unpacked.status).toBe(200);
      expect(value(unpacked, 'content-encoding')).toBe('gzip');
      expect(unpacked.raw_body).toMatchObject({ encoding: 'utf8', truncated: false });
      expect(unpacked.raw_body?.data).toContain('<h1 id="kept">Kept, gzipped</h1>');
      if (subject.keptHeadsFile !== undefined) {
        // Where the engine has lost what it kept, the wire's `304` and its
        // own fields: a status it cannot know is never made up.
        await rm(path.join(root, 'personas', 'personas', 'revalidated', subject.keptHeadsFile));
        const unknown = await withContext('revalidated', (context) =>
          go(context, address, { capture: DOM }),
        );
        expect(unknown.status).toBe(304);
        expect(value(unknown, 'content-type')).toBeNull();
        expect(value(unknown, 'etag')).toBe('"v1"');
        expect(unknown.dom_html).toContain('id="kept"');
      }
    });

    it('gives the raw body as the site sent it, in every encoding (F565, F566, F614)', async () => {
      const RAW: CaptureOptions = { ...NO_CAPTURE, raw: true };
      const bytesOf = (body: PageResult['raw_body']) =>
        Buffer.from(body?.data ?? '', body?.encoding === 'base64' ? 'base64' : 'utf8').toString(
          'hex',
        );
      const sentFor = async (at: string) => {
        const answer = await fetch(`http://127.0.0.1:${site.port}${at}`);
        return Buffer.from(await answer.arrayBuffer()).toString('hex');
      };
      const titles = {
        koi8: 'Привет',
        'koi8-gzip': 'Привет',
        'euc-jp': '日本語',
        gb18030: '中文𠀀',
        'iso-2022-jp': '日本語',
        'utf-16-marked': 'Привет',
        'utf-16be': 'Привет',
        'utf-8-marked': 'Привет',
        'utf-8-broken': 'П\uFFFD',
      };
      const read: Record<string, unknown> = {};
      const sent: Record<string, unknown> = {};
      await withContext('encoded', async (context) => {
        for (const [name, title] of Object.entries(titles)) {
          const result = await go(context, named(`/encoded/${name}`), { capture: RAW });
          read[name] = { title: result.title, body: bytesOf(result.raw_body) };
          sent[name] = { title, body: await sentFor(`/encoded/${name}`) };
        }
        // In a flow, of the page it is on.
        const run = await flow(context, {
          timeout_ms: 60_000,
          capture: RAW,
          actions: [
            { action: 'goto', url: named('/encoded/koi8') },
            { action: 'goto', url: named('/encoded/euc-jp') },
          ],
        });
        read['flow'] = bytesOf(run.final.result.raw_body);
        sent['flow'] = await sentFor('/encoded/euc-jp');
        // Cut behind the title's first letter: in KOI8-R it is the byte a
        // character of UTF-8 may begin with.
        for (const name of ['koi8', 'utf-16-marked']) {
          const at = `/encoded/${name}`;
          const cut = await go(context, named(at), { capture: RAW, max_body_bytes: 35 });
          read[`${name} cut`] = [cut.raw_body?.truncated, bytesOf(cut.raw_body)];
          sent[`${name} cut`] = [true, (await sentFor(at)).slice(0, 70)];
        }
        await go(context, named('/encoded/kept'));
      });
      // The page the browser kept, which the site answers with a `304`.
      await withContext('encoded', async (context) => {
        await site.reset();
        const kept = await go(context, named('/encoded/kept'), { capture: RAW });
        // Asked for once, by the browser: a body costs the site no request.
        expect(await askedFor('/encoded/')).toEqual(['/encoded/kept']);
        read['kept'] = bytesOf(kept.raw_body);
        sent['kept'] = await sentFor('/encoded/kept');
      });
      measured('raw bodies', read);
      expect(read).toEqual(sent);
    });

    it('gives a PDF the browser shows as the site sent it, never the page that shows it (F609)', async () => {
      await withContext('shown-pdf', async (context) => {
        // The second is still on its way as Chrome's page for it is whole,
        // and long so though its site would give parts of it.
        for (const at of ['/shown.pdf', '/shown.pdf?kb=300&parts&pauses=6000']) {
          const sent = await fetch(`http://127.0.0.1:${site.port}${at}`);
          const file = Buffer.from(await sent.arrayBuffer());
          await site.reset();
          const result = await go(context, named(at), { capture: { ...NO_CAPTURE, raw: true } });
          expect(result, at).toMatchObject({ status: 200, error: null, missing: [] });
          expect(result.raw_body?.encoding, at).toBe('base64');
          expect(Buffer.from(result.raw_body?.data ?? '', 'base64').equals(file), at).toBe(true);
          // Firefox's own viewer asks for parts of a file whose site gives them.
          const whole = (await site.requests()).filter(
            ({ path: asked, headers }) =>
              asked.startsWith('/shown.pdf') &&
              !headers.some(([name]) => name.toLowerCase() === 'range'),
          );
          expect(
            whole.map(({ path: asked }) => asked),
            at,
          ).toEqual([at]);
        }
      });
    });

    it('lets a page that moves itself away under the persona’s hand end where it went (F192)', async () => {
      await withContext('moving', async (context) => {
        // A meta refresh of `0` sends the tab on at once, while the hand
        // starts to read where the page is to scroll it; whether a read is
        // under way when the document goes is a race, so each page is
        // visited a few times. A read cut so ends the hand's work, and the
        // capture says where the tab went: the page that loaded there, or
        // where nothing answered (the test proxy refuses every tunnel).
        // Where the hand is done before the page moves, the dwell gives the
        // move its time, as for the still visit above.
        const gone = 'https://gone.kage.test/away';
        const human = { seed: SEEDS.first, scroll_depth: 0.6, wander: false };
        for (let round = 0; round < 5; round += 1) {
          const landed = await go(
            context,
            named(`/guard/meta?to=${encodeURIComponent(named('/landing'))}`),
            { capture: DOM, dwell_ms: 1500, behavior: human },
          );
          expect(landed, `round ${round}`).toMatchObject({
            final_url: named('/landing'),
            status: 200,
            error: null,
          });
          expect(landed.dom_html, `round ${round}`).toContain('id="landing"');
          expect(landed.behavior?.seed, `round ${round}`).toBe(SEEDS.first);

          const moved = await go(context, named(`/guard/meta?to=${encodeURIComponent(gone)}`), {
            capture: DOM,
            dwell_ms: 1500,
            behavior: human,
          });
          expect(moved, `round ${round}`).toMatchObject({
            final_url: gone,
            status: null,
            dom_html: null,
            title: null,
          });
          expect(moved.error?.code, `round ${round}`).toBe('navigation_failed');
        }
      });
    });

    it('takes a 304 the browser kept no page for as the site’s answer behind a redirect and from a flow’s goto (QA round four, b85-01)', async () => {
      const notModified = (id: string) => `/status/not-modified?id=${id}`;
      const unkept = (id: string) => named(notModified(id));
      const hopTo = (to: string) => `/guard/redirect?to=${encodeURIComponent(to)}`;
      const via = (id: string) => named(hopTo(notModified(id)));
      // Two hops, the second on another site (a loopback name, through the
      // proxy as well), and the 304 there.
      const across = (id: string) => named(hopTo(secure(hopTo(notModified(id)))));
      const acrossHops = (id: string) => [
        [across(id), 302],
        [secure(hopTo(notModified(id))), 302],
      ];
      const seen = (result: PageResult) =>
        JSON.stringify({
          url: result.url,
          status: result.status,
          final_url: result.final_url,
          error: result.error,
          headers: result.headers,
          redirects: result.redirects,
          unanswered_url: result.unanswered_url,
          dom: result.dom_html?.slice(0, 80) ?? null,
        });
      const hops = (result: PageResult) => result.redirects.map((hop) => [hop.url, hop.status]);
      // Where Kage takes an answer with no page to have come from: the last
      // hop's target, else the page's `url` (the executor's `answered_at`;
      // the tab's address is the page before). The review of #106: a
      // flow's page-less `goto` named the tab's address as its `url`.
      const answeredAt = (result: PageResult) => {
        const last = result.redirects.at(-1);
        const location = last?.location ?? null;
        return last === undefined || location === null
          ? result.url
          : new URL(location, last.url).href;
      };
      const site304 = (result: PageResult, at: string) => {
        expect(result.status, seen(result)).toBe(304);
        expect(result.headers.find((header) => header.name.toLowerCase() === 'etag')?.value).toBe(
          '"x"',
        );
        // Broken off as at a `204` in Chrome, shown in Camoufox: never a
        // load that failed.
        expect(result.error?.code ?? null, seen(result)).toBe(
          subject.name === 'chromium' ? 'aborted' : null,
        );
        expect(result.final_url, seen(result)).toBe(at);
        expect(answeredAt(result), seen(result)).toBe(at);
        expect(result.unanswered_url).toBeNull();
      };
      const went = (run: Awaited<ReturnType<typeof flow>>, steps: number) => {
        expect(
          run.steps.map((step) => [step.action, step.ok]),
          JSON.stringify(run.steps.map((step) => step.error)),
        ).toEqual(Array.from({ length: steps }, () => ['goto', true]));
      };
      await withContext('unkept-304', async (context) => {
        // Typed, behind a redirect: the redirect is a hop of the chain.
        const redirected = await go(context, via('typed-via'), { capture: DOM });
        site304(redirected, unkept('typed-via'));
        expect(hops(redirected)).toEqual([[via('typed-via'), 302]]);
        // Behind two redirects, the second on another site.
        const far = await go(context, across('typed-across'), { capture: DOM });
        site304(far, secure(notModified('typed-across')));
        expect(hops(far)).toEqual(acrossHops('typed-across'));
        // A flow's goto, straight (as its first step too, the tab on
        // `about:blank`), behind a redirect and behind two: the step went
        // where it was sent, and the flow's page is the site's 304, at its
        // own address.
        for (const [address, at, chain, first] of [
          [unkept('flow-first'), unkept('flow-first'), [], true],
          [unkept('flow'), unkept('flow'), [], false],
          [via('flow-via'), unkept('flow-via'), [[via('flow-via'), 302]], false],
          [
            across('flow-across'),
            secure(notModified('flow-across')),
            acrossHops('flow-across'),
            false,
          ],
        ] as const) {
          const run = await flow(context, {
            actions: [
              ...(first ? [] : [{ action: 'goto' as const, url: named('/landing') }]),
              { action: 'goto', url: address },
            ],
          });
          went(run, first ? 1 : 2);
          site304(run.final.result, at);
          expect(hops(run.final.result), seen(run.final.result)).toEqual(chain);
          // The page's `url`: the goto's address where the tab shows nothing
          // of the answer (Chrome), the 304's own where it shows it
          // (Camoufox), which is the same address on a straight road.
          expect(run.final.result.url, seen(run.final.result)).toBe(
            subject.name === 'chromium' ? address : at,
          );
        }
        // A flow's goto answered with no content, straight (as its first
        // step too) and behind a redirect: a step that went where it was
        // sent, as typed (both engines failed it `aborted`).
        for (const [address, at, status, first] of [
          [named('/no-content?id=first'), named('/no-content?id=first'), 204, true],
          [named('/no-content?status=205'), named('/no-content?status=205'), 205, false],
          [
            named('/no-content/after-redirect'),
            named('/no-content?status=204&via=redirect'),
            204,
            false,
          ],
        ] as const) {
          const run = await flow(context, {
            actions: [
              ...(first ? [] : [{ action: 'goto' as const, url: named('/landing') }]),
              { action: 'goto', url: address },
            ],
          });
          went(run, first ? 1 : 2);
          if (first) {
            expect(run.final.result.url, seen(run.final.result)).toBe(address);
          }
          expect(run.final.result, seen(run.final.result)).toMatchObject({
            status,
            final_url: at,
            dom_html: null,
          });
          expect(answeredAt(run.final.result), seen(run.final.result)).toBe(at);
          // As a typed address so answered reads: what Kage takes for the
          // site's answer with no page.
          expect(run.final.result.error?.code).toBe('aborted');
        }
        // A flow's goto answered with a file is no answer with no page: the
        // step still fails, broken off, as before.
        const saved = await flow(context, {
          actions: [
            { action: 'goto', url: named('/landing') },
            { action: 'goto', url: named('/download?flow') },
          ],
        });
        expect(saved.steps.map((step) => [step.action, step.ok])).toEqual([
          ['goto', true],
          ['goto', false],
        ]);
        expect(saved.steps[1]?.error ?? '').toMatch(/^aborted: /);
        if (subject.name === 'chromium') {
          // Behind a redirect to Chrome's unkept 304 the tab still shows
          // the page before. That page giving itself another address (no
          // document, no response) names nothing of the 304 as unanswered:
          // the redirect's target did answer (review of #106).
          const after = await flow(context, {
            actions: [
              { action: 'goto', url: named('/spa') },
              { action: 'goto', url: via('spa-via') },
              { action: 'click', selector: '#push' },
              { action: 'wait_for', url: '/spa/second?view=2', timeout_ms: 5000 },
            ],
          });
          expect(
            after.steps.map((step) => [step.action, step.ok]),
            JSON.stringify(after.steps.map((step) => step.error)),
          ).toEqual([
            ['goto', true],
            ['goto', true],
            ['click', true],
            ['wait_for', true],
          ]);
          expect(after.final.result, seen(after.final.result)).toMatchObject({
            status: 200,
            final_url: named('/spa/second?view=2'),
            error: null,
          });
          expect(after.final.result.unanswered_url, seen(after.final.result)).toBeNull();
        }
      });
    });

    it('reports nothing of the page the tab still shows after a flow’s goto answered with no page, and that page once the tab leaves it (review of #106)', async () => {
      const unkept = (id: string) => named(`/status/not-modified?id=${id}`);
      const via = (id: string) =>
        named(`/guard/redirect?to=${encodeURIComponent(`/status/not-modified?id=${id}`)}`);
      const slow = named('/slow?ms=15000');
      const json = { content_types: ['application/json'], max_bytes: 10_000 };
      const look = (result: PageResult) =>
        JSON.stringify({
          url: result.url,
          status: result.status,
          final_url: result.final_url,
          error: result.error,
          xhr: result.xhr.map((entry) => entry.url),
          console: result.console.length,
          challenge: result.challenge,
          unanswered_url: result.unanswered_url,
        });
      const steps = (run: Awaited<ReturnType<typeof flow>>) =>
        run.steps.map((step) => [step.action, step.ok, step.error]);
      // The answers with no page each engine breaks a load off at: a `204`
      // in both (late, so that the page before asks for more meanwhile), and
      // Chrome's unkept `304` (Camoufox shows that one, a page of its own).
      const pageless = [
        named('/no-content?delay=600'),
        ...(subject.name === 'chromium' ? [unkept('review-polling')] : []),
      ];
      await withContext('pageless-review', async (context) => {
        // What the page before gives a capture of its own: data, console
        // lines (Chrome's own log, for the address that is not there),
        // scripts and a challenge vendor's frame. So the captures below
        // that carry none of it say something.
        const before = await flow(context, {
          actions: [
            { action: 'goto', url: named('/polling') },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: { ...NO_CAPTURE, xhr: json, console: true } },
          ],
        });
        const own = before.steps.at(-1)?.capture ?? null;
        expect(own, JSON.stringify(steps(before))).not.toBeNull();
        expect(own?.xhr.length ?? 0, own === null ? '' : look(own)).toBeGreaterThan(0);
        expect(own?.console.length ?? 0, own === null ? '' : look(own)).toBeGreaterThan(0);
        expect(own?.challenge, own === null ? '' : look(own)).toMatchObject({
          vendors: ['cloudflare'],
          iframe_hosts: ['fixture.kage.test'],
          script_hosts: ['fixture.kage.test'],
        });
        for (const address of pageless) {
          // The page before goes on asking for data and writing to its
          // console: none of that, and none of its signals, is the capture's.
          const polled = await flow(context, {
            actions: [
              { action: 'goto', url: named('/polling') },
              { action: 'goto', url: address },
              { action: 'wait_for', ms: 300 },
              { action: 'extract', capture: { ...NO_CAPTURE, xhr: json, console: true } },
            ],
          });
          const capture = polled.steps.at(-1)?.capture;
          expect(capture, JSON.stringify(steps(polled))).toBeDefined();
          if (capture === undefined || capture === null) {
            continue;
          }
          expect(capture, look(capture)).toMatchObject({
            url: address,
            xhr: [],
            console: [],
            challenge: { interstitial: false, vendors: [], script_hosts: [], iframe_hosts: [] },
            dom_html: null,
          });
          // The page before gave itself another address by a step no watch
          // saw: the flow's page is that page again, not the answer.
          const moved = await flow(context, {
            actions: [
              { action: 'goto', url: named('/spa') },
              { action: 'goto', url: address },
              { action: 'click', selector: '#push', human: false },
              { action: 'wait_for', url: '/spa/second?view=2', timeout_ms: 5000 },
              { action: 'extract', capture: DOM },
            ],
          });
          expect(
            steps(moved).every(([, ok]) => ok === true),
            JSON.stringify(steps(moved)),
          ).toBe(true);
          const spa = moved.steps.at(-1)?.capture ?? null;
          expect(spa, spa === null ? 'no capture' : look(spa)).toMatchObject({
            status: 200,
            final_url: named('/spa/second?view=2'),
            error: null,
          });
          expect(spa?.dom_html).toContain('<h1 id="view">second view</h1>');
          // The page before's link to the next page: a document of its own,
          // with nothing of the page before in it.
          const next = await flow(context, {
            actions: [
              { action: 'goto', url: named('/polling') },
              { action: 'goto', url: address },
              { action: 'click', selector: '#next' },
              { action: 'extract', capture: { ...NO_CAPTURE, xhr: json } },
            ],
          });
          const landed = next.steps.at(-1)?.capture ?? null;
          expect(
            landed,
            landed === null ? JSON.stringify(steps(next)) : look(landed),
          ).toMatchObject({ status: 200, final_url: named('/landing?from=polling') });
          // What came to the page before between the answer and the moment
          // the browser committed the next page (its own time: Chrome waits
          // for body bytes to sniff a page sent without a `Content-Type`) is
          // still counted as the next page's: a handful at most here, at the
          // page before's pace, where everything since the `goto` was
          // before (about twenty, with the drop undone). And the next
          // page is a document of its own, timed from its own answer, not
          // the `goto`'s state taken over (the second review of #106).
          expect(landed?.xhr.length ?? 0, landed === null ? '' : look(landed)).toBeLessThanOrEqual(
            8,
          );
          expect(
            landed?.timing.ttfb_ms ?? Number.POSITIVE_INFINITY,
            landed === null ? '' : JSON.stringify(landed.timing),
          ).toBeLessThan(300);
          // The page before gave itself another address and sent the tab
          // where nothing answers since: that address is named, as from
          // that page (review of #106, the carry of sched-01). Camoufox
          // only: Chrome answered no read of the page while that load was
          // under way, before this review's changes too (F238).
          if (subject.name === 'firefox') {
            const left = await flow(context, {
              timeout_ms: 30_000,
              actions: [
                { action: 'goto', url: named('/onward') },
                { action: 'goto', url: address },
                // The persona's hand: the driver's click waits for the load.
                { action: 'click', selector: '#leave', timeout_ms: 3000 },
              ],
            });
            expect(left.final.result, look(left.final.result)).toMatchObject({
              final_url: named('/onward/pushed'),
              unanswered_url: slow,
            });
          }
          // The page before's link where nothing answers, by a redirect:
          // its last hop is named, as without the goto before it (sched-01).
          const onward = await flow(context, {
            timeout_ms: 30_000,
            actions: [
              { action: 'goto', url: named('/onward?via=redirect') },
              { action: 'goto', url: address },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
            ],
          });
          expect(onward.final.result.unanswered_url, look(onward.final.result)).toBe(slow);
        }
        // Straight to where nothing answers, after a redirect's unkept 304
        // (Chrome; Camoufox shows the 304): that address is named, the 304's
        // is not.
        if (subject.name === 'chromium') {
          const straight = await flow(context, {
            timeout_ms: 30_000,
            actions: [
              { action: 'goto', url: named('/onward') },
              { action: 'goto', url: via('review-onward') },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
            ],
          });
          expect(straight.final.result.unanswered_url, look(straight.final.result)).toBe(slow);
        }
        // A `goto` answered with a page, late: what the page before fetched
        // while it waited is not the next page's (review of #106). A handful
        // at most, where they arrived between the answer and the browser's
        // commit of the page (about twenty, with the drop undone).
        const waited = await flow(context, {
          actions: [
            { action: 'goto', url: named('/polling') },
            { action: 'goto', url: named('/slow?ms=1000') },
            { action: 'extract', capture: { ...NO_CAPTURE, xhr: json } },
          ],
        });
        const late = waited.steps.at(-1)?.capture ?? null;
        expect(late, late === null ? JSON.stringify(steps(waited)) : look(late)).toMatchObject({
          status: 200,
          final_url: named('/slow?ms=1000'),
        });
        expect(late?.xhr.length ?? 0, late === null ? '' : look(late)).toBeLessThanOrEqual(8);
        // One address, a page and then no page: the tab still shows the
        // page, which a script then gives another address. That page is the
        // flow's again, not the answer, though it was loaded from the very
        // address that answered with none (review of #106).
        const flip = `${subject.name}-${Date.now().toString(36)}`;
        const flipped = await flow(context, {
          actions: [
            { action: 'goto', url: named(`/spa?flip=${flip}`) },
            { action: 'goto', url: named(`/spa?flip=${flip}`) },
            { action: 'click', selector: '#push', human: false },
            { action: 'wait_for', url: '/spa/second?view=2', timeout_ms: 5000 },
            { action: 'extract', capture: DOM },
          ],
        });
        const again = flipped.steps.at(-1)?.capture ?? null;
        expect(again, again === null ? JSON.stringify(steps(flipped)) : look(again)).toMatchObject({
          status: 200,
          final_url: named('/spa/second?view=2'),
          error: null,
        });
        expect(again?.dom_html).toContain('<h1 id="view">second view</h1>');
        // The goto's fragment is no part of the page's address.
        const fragment = await flow(context, {
          actions: [
            { action: 'goto', url: named('/landing') },
            { action: 'goto', url: named('/no-content?id=fragment#part') },
          ],
        });
        expect(fragment.final.result, look(fragment.final.result)).toMatchObject({
          url: named('/no-content?id=fragment'),
          final_url: named('/no-content?id=fragment'),
          status: 204,
        });
      });
    });

    it('reports nothing of another page: of the one a reused tab still shows where the address typed into it brought none, and in a flow the log lines of each page as its own', async () => {
      const json = { content_types: ['application/json'], max_bytes: 10_000 };
      const all: CaptureOptions = {
        ...NO_CAPTURE,
        dom: true,
        links: true,
        xhr: json,
        console: true,
        screenshot: { full_page: false, format: 'png' },
      };
      const look = (result: PageResult) =>
        JSON.stringify({
          final_url: result.final_url,
          status: result.status,
          title: result.title,
          dom: result.dom_html?.slice(0, 80),
          xhr: result.xhr.length,
          console: result.console.length,
          challenge: result.challenge,
          error: result.error,
        });
      const via = (to: string) => named(`/guard/redirect?to=${encodeURIComponent(to)}`);
      const typed: [address: string, at: string, status: number | null, error: string][] = [
        ...(['/no-content?delay=400', '/no-content?status=205&delay=400'] as const).map(
          (path): [string, string, number, string] => [
            named(path),
            named(path),
            path.includes('205') ? 205 : 204,
            'aborted',
          ],
        ),
        // A file the browser saves: its tab stays where it was (F120).
        [named('/download?typed'), named('/download?typed'), 200, 'aborted'],
        [via('/download?via'), named('/download?via'), 200, 'aborted'],
        // Nothing answered in time, straight and behind a redirect.
        [named('/slow?ms=15000'), named('/slow?ms=15000'), null, 'timeout'],
        [via('/slow?ms=15000'), via('/slow?ms=15000'), 302, 'timeout'],
        // Answered, and too little of it came for the browser to show it:
        // only Camoufox's driver names such an answer.
        [
          named('/slow/body?ms=15000'),
          named('/slow/body?ms=15000'),
          subject.name === 'firefox' ? 200 : null,
          'timeout',
        ],
        // Chrome's 304 of a page it has not kept (Camoufox shows it).
        ...(subject.name === 'chromium'
          ? ([
              [
                named('/status/not-modified?id=typed'),
                named('/status/not-modified?id=typed'),
                304,
                'aborted',
              ],
            ] as [string, string, number, string][])
          : []),
      ];
      await withContext('provenance', async (context) => {
        for (const [index, [address, at, status, error]] of typed.entries()) {
          const tab = `job-${index}`;
          const before = await go(context, named('/polling'), {
            tab,
            capture: all,
            wait: { until: 'load', extra_ms: 400 },
          });
          // What the page in the tab has to give, so that the rest says something.
          expect(before.xhr.length, look(before)).toBeGreaterThan(0);
          expect(before.console.length, look(before)).toBeGreaterThan(0);
          expect(before.challenge.vendors, look(before)).toEqual(['cloudflare']);
          const result = await go(context, address, { tab, capture: all, timeout_ms: 1500 });
          expect(result, `${address} ${look(result)}`).toMatchObject({
            url: address,
            final_url: at,
            status,
            error: { code: error },
            title: null,
            dom_html: null,
            links: null,
            screenshot: null,
            xhr: [],
            console: [],
            challenge: {
              vendors: [],
              script_hosts: [],
              iframe_hosts: [],
              interstitial: false,
              marker: null,
            },
          });
        }
        if (subject.name === 'chromium') {
          // Chrome's own line on an error document comes with that document,
          // and is its.
          const missing = await go(context, named('/polling/missing'), { capture: all });
          expect(missing.console, look(missing)).toMatchObject([
            { source: 'network', url: named('/polling/missing') },
          ]);
        }
        const run = await flow(context, {
          actions: [
            { action: 'goto', url: named('/polling') },
            { action: 'wait_for', ms: 3000 },
            { action: 'extract', capture: { ...NO_CAPTURE, console: true } },
            { action: 'goto', url: named('/landing') },
            { action: 'extract', capture: { ...NO_CAPTURE, console: true } },
            { action: 'back' },
            { action: 'wait_for', ms: 200 },
            { action: 'extract', capture: { ...NO_CAPTURE, console: true } },
          ],
        });
        const [polled, landed, again] = run.steps.flatMap((step) =>
          step.capture === null ? [] : [step.capture],
        );
        // The lines of three seconds were the page before's. The few it
        // wrote between the next page's answer and the browser's commit of it
        // still count as that one's: room for two seconds of them on a busy
        // machine.
        const before = polled?.console.length ?? 0;
        expect(before).toBeGreaterThan(5);
        expect(landed?.final_url).toBe(named('/landing'));
        expect(landed?.console.length).toBeLessThan((before * 2) / 3);
        // The page that came back has lines of its own again.
        expect(again?.final_url).toBe(named('/polling'));
        expect(again?.console.length).toBeGreaterThan(0);
      });
    });

    it('describes the page the tab shows where a download begins while it loads, and names the file where the page went to one (the review of #119)', async () => {
      const all: CaptureOptions = {
        ...NO_CAPTURE,
        dom: true,
        raw: true,
        links: true,
        xhr: { content_types: ['application/json'], max_bytes: 10_000 },
        screenshot: { full_page: false, format: 'png' },
      };
      await withContext('downloading', async (context) => {
        const cases: [string, string | null][] = [
          ['/downloading', null],
          // Before its load has ended, and after.
          ['/downloading?self=300', named('/download?self')],
          ['/downloading?self=1200', named('/download?self')],
        ];
        for (const [path, file] of cases) {
          const url = named(path);
          const result = await go(context, url, {
            capture: all,
            wait: { until: 'load', extra_ms: 700 },
          });
          expect(result, path).toMatchObject({
            url,
            final_url: url,
            status: 200,
            error: null,
            title: 'Your download starts now',
            xhr: [{ url: named('/api/time?downloading') }],
            unanswered_url: file,
            documents_unanswered: [],
            documents: file === null ? [url] : [url, file, url],
          });
          expect(result.raw_body?.data, path).toContain('<h1>Your download starts now</h1>');
          expect(result.dom_html, path).toContain('<h1>Your download starts now</h1>');
          expect(result.links?.length, path).toBeGreaterThan(0);
          expect(result.screenshot, path).not.toBeNull();
        }
        const run = await flow(context, {
          actions: [
            { action: 'goto', url: named('/landing') },
            { action: 'goto', url: named('/downloading?self=300') },
          ],
          capture: all,
        });
        expect(run.steps.map((step) => step.ok)).toEqual([true, true]);
        expect(run.final.result).toMatchObject({
          final_url: named('/downloading?self=300'),
          title: 'Your download starts now',
          unanswered_url: named('/download?self'),
        });
      });
    });

    it('holds to the page where a click, a step or an address of its own leads to a download (the second review of #119)', async () => {
      const all: CaptureOptions = {
        ...NO_CAPTURE,
        dom: true,
        xhr: { content_types: ['application/json'], max_bytes: 10_000 },
      };
      const downloads = 'Your download starts now';
      await withContext('downloading-by-click', async (context) => {
        for (const [path, file] of [
          ['/downloading', null],
          ['/downloading?self=300', named('/download?self')],
        ] as const) {
          const result = await follow(context, named('/downloading/from'), named(path), {
            capture: all,
            wait: { until: 'load', extra_ms: 500 },
            behavior: { seed: SEEDS.other },
          });
          expect(result, path).toMatchObject({
            final_url: named(path),
            status: 200,
            error: null,
            title: downloads,
            xhr: [{ url: named('/api/time?downloading') }],
            unanswered_url: file,
            behavior: { entry: { outcome: 'arrived' } },
          });
        }
        // What fails on the page later is the page's, not the file's site's.
        const late = await go(context, named('/downloading?self=300'), {
          capture: all,
          wait: { until: 'load', selector: '#never' },
          timeout_ms: 3000,
        });
        expect(late).toMatchObject({
          status: 200,
          title: downloads,
          error: { code: 'timeout' },
          unanswered_url: null,
          documents_unanswered: [],
        });
        const idle = await go(context, named('/downloading?self=300'), {
          capture: all,
          wait: { until: 'network_idle' },
        });
        expect(idle).toMatchObject({ error: null, title: downloads });
        const onward = await flow(context, {
          actions: [{ action: 'goto', url: named('/downloading/from?go') }],
          capture: all,
        });
        expect(onward.steps[0]).toMatchObject({ ok: true });
        expect(onward.steps[0]?.duration_ms).toBeLessThan(10_000);
        expect(onward.final.result).toMatchObject({ title: downloads });
        const own = await flow(context, {
          actions: [
            { action: 'goto', url: named('/export') },
            { action: 'wait_for', ms: 900 },
          ],
          capture: all,
        });
        expect(own.final.result).toMatchObject({
          final_url: named('/export'),
          title: 'Export',
          xhr: [{ url: named('/api/time?export') }],
        });
        expect(own.final.result.headers).not.toHaveProperty('content-disposition');
      });
    });

    it('ends a click whose script saves a file and asks for no document at once, as a download (the third review of #119)', async () => {
      await withContext('saving-by-script', async (context) => {
        for (const path of ['/archive.zip?frame', '/archive.zip?blob']) {
          const began = Date.now();
          const saved = await follow(context, named('/downloading/from'), named(path), {
            behavior: { seed: SEEDS.other },
          });
          expect(saved, path).toMatchObject({
            error: { code: 'aborted' },
            status: null,
            title: null,
            behavior: { clicks: 1, entry: null },
          });
          expect(Date.now() - began, path).toBeLessThan(12_000);
        }
      });
    });

    describe('a file the browser saves', () => {
      const FILE: CaptureOptions = { ...NO_CAPTURE, raw: true };
      const givenUp = async () =>
        (await (await fetch(`http://127.0.0.1:${site.port}/downloads/given-up`)).json()) as number;
      /** The files the drivers' browsers have on the disk. */
      const onDisk = async () => {
        const kept: string[] = [];
        for (const name of await readdir(tmpdir())) {
          if (/^(playwright|patchright|kage-downloads-)/.test(name)) {
            kept.push(...(await readdir(path.join(tmpdir(), name)).catch(() => [])));
          }
        }
        return kept;
      };

      it('is the result, asked for once, and is gone from the disk after it (F225)', async () => {
        await withContext('file', async (context) => {
          await site.reset();
          const typed = await go(context, named('/download?typed'), {
            capture: { ...FILE, dom: true, pdf: {} },
          });
          expect(typed).toMatchObject({
            error: { code: 'aborted' },
            status: 200,
            final_url: named('/download?typed'),
            dom_html: null,
            raw_body: { data: 'file body', encoding: 'utf8', bytes: 9, truncated: false },
            download: { file_name: 'file.bin' },
            missing: [
              { what: 'dom_html', reason: 'no_document' },
              { what: 'pdf', reason: 'no_document' },
            ],
          });
          // Whoever asks for the document gets the file in its place.
          const asDocument = await go(context, named('/download?document'), { capture: DOM });
          expect(asDocument.raw_body?.data).toBe('file body');
          // Only its name, where neither was asked for, or no file is wanted.
          const named_ = await go(context, named('/download?endless&unwanted'), {
            capture: { ...DOM, file: false },
          });
          expect(named_).toMatchObject({
            raw_body: null,
            download: { file_name: 'file.bin' },
            missing: [{ what: 'dom_html', reason: 'no_document' }],
          });
          const unread = await go(context, named('/download?unread'));
          expect(unread).toMatchObject({
            raw_body: null,
            download: { file_name: 'file.bin' },
            missing: [],
          });
          const via = await go(
            context,
            named(`/guard/redirect?to=${encodeURIComponent('/download?via')}`),
            { capture: FILE },
          );
          expect(via).toMatchObject({
            status: 200,
            final_url: named('/download?via'),
            raw_body: { data: 'file body' },
            unanswered_url: null,
          });
          // Clicked: the file of the link, a frame's, one a script made.
          for (const [link, data] of [
            ['/archive.zip', 'PK file body'],
            ['/archive.zip?frame', 'file body'],
            ['/archive.zip?blob', null],
          ] as const) {
            const clicked = await follow(context, named('/downloading/from'), named(link), {
              capture: FILE,
              behavior: { seed: SEEDS.other },
            });
            expect(clicked, link).toMatchObject({
              error: { code: 'aborted' },
              missing: [],
              behavior: { clicks: 1 },
            });
            expect(clicked.download, link).not.toBeNull();
            if (data === null) {
              expect(clicked.raw_body?.bytes, link).toBeGreaterThan(0);
            } else {
              expect(clicked.raw_body?.data, link).toBe(data);
            }
            // The address its bytes came from, which Kage checks.
            expect(clicked.final_url, link).toBe(
              link === '/archive.zip?frame' ? named('/download?in-frame') : named(link),
            );
          }
          for (const path of ['/download?typed', '/download?document', '/download?via']) {
            expect(await askedFor(path), path).toEqual([path]);
          }
          expect(await askedFor('/download?in-frame')).toHaveLength(1);
          await expect.poll(onDisk, { timeout: 20_000 }).toEqual([]);
          // A page after a file has none.
          const page = await go(context, named('/landing'), { capture: FILE });
          expect(page).toMatchObject({ error: null, download: null, missing: [] });
        });
      });

      it('is cut at its limit, and given up there, when its time is over and when its caller leaves (F225)', async () => {
        await withContext('endless-file', async (context) => {
          const before = await givenUp();
          const long = await go(context, named('/download?bytes=3000000'), {
            capture: FILE,
            max_body_bytes: 1000,
          });
          expect(long.raw_body).toMatchObject({ truncated: true, data: 'a'.repeat(1000) });
          expect(long.raw_body?.bytes).toBeGreaterThan(1000);

          const endless = await go(context, named('/download?endless'), {
            capture: FILE,
            max_body_bytes: 500_000,
          });
          expect(endless.raw_body).toMatchObject({ truncated: true });
          expect(endless.raw_body?.data).toHaveLength(500_000);
          await expect.poll(givenUp, { timeout: 5000 }).toBe(before + 1);

          // At its own limit where the document has a larger one (F88).
          const apart = await go(context, named('/download?endless'), {
            capture: DOM,
            max_body_bytes: 10_000_000,
            max_file_bytes: 1000,
          });
          expect(apart.raw_body).toMatchObject({ truncated: true, data: 'a'.repeat(1000) });
          await expect.poll(givenUp, { timeout: 5000 }).toBe(before + 2);

          const late = await go(context, named('/download?endless'), {
            capture: FILE,
            timeout_ms: 3000,
          });
          // As the http path fails with a body it did not get in time.
          expect(late).toMatchObject({
            error: { code: 'timeout' },
            final_url: named('/download?endless'),
            raw_body: null,
            download: null,
            missing: [],
          });
          await expect.poll(givenUp, { timeout: 5000 }).toBe(before + 3);

          const caller = new AbortController();
          setTimeout(() => {
            caller.abort();
          }, 2500);
          await context
            .navigate(
              {
                url: named('/download?endless'),
                wait: { until: 'load' },
                capture: FILE,
                timeout_ms: 60_000,
              },
              { ...env, signal: caller.signal },
            )
            .catch(() => undefined);
          await expect.poll(givenUp, { timeout: 5000 }).toBe(before + 4);
          await expect.poll(onDisk, { timeout: 5000 }).toEqual([]);
        });
      });
    });

    it('is no answer where it breaks off, and is one where it only pauses (F389)', async () => {
      await withContext('persona-download-breaks', async (context) => {
        const visit = (path: string) =>
          go(context, named(path), {
            capture: { ...NO_CAPTURE, raw: true },
            timeout_ms: 20_000,
          });
        // The first visit of a browser, and one after a page.
        for (const path of ['/download?pauses=1500&first', '/download?pauses=1500&after']) {
          const paused = await visit(path);
          expect(paused.error, path).toMatchObject({ code: 'aborted' });
          expect(paused.raw_body?.data, path).toBe('a'.repeat(2000));
          await go(context, named('/landing'));
        }
        // Never `timeout`: it ends soon after the site hung up.
        expect((await visit('/download?breaks=300')).error).toMatchObject({
          code: 'navigation_failed',
        });
        expect((await go(context, named('/landing'))).error).toBeNull();
        // Nor is it after one that was only named, whether that broke off
        // right before the next visit or in it (F581).
        const onlyNamed = async (path: string) => {
          const began = Date.now();
          const unread = await go(context, named(path), {
            capture: { ...NO_CAPTURE, file: false },
            timeout_ms: 20_000,
          });
          expect(unread.error, path).toMatchObject({ code: 'aborted' });
          return () => Date.now() - began;
        };
        const since = await onlyNamed('/download?breaks=2000&named');
        await sleep(Math.max(2100 - since(), 0));
        expect((await visit('/download?breaks=300&later')).error).toMatchObject({
          code: 'navigation_failed',
        });
        const age = await onlyNamed('/download?breaks=14000&named');
        const pauses = Math.max(16_500 - age(), 1500);
        const meanwhile = await visit(`/download?pauses=${pauses}&meanwhile`);
        expect(meanwhile.error).toMatchObject({ code: 'aborted' });
        expect(meanwhile.raw_body?.data).toBe('a'.repeat(2000));
        for (const path of ['/download?breaks=300&last', '/download?breaks=300&again']) {
          expect((await visit(path)).error, path).toMatchObject({ code: 'navigation_failed' });
        }
        // In a tab that is kept, as a crawl's: what Firefox shows of the
        // first file stays, and says nothing of the next one.
        const kept = (path: string) =>
          go(context, named(path), {
            tab: 'crawl',
            capture: { ...NO_CAPTURE, raw: true },
            timeout_ms: 20_000,
          });
        await kept('/landing');
        expect((await kept('/download?breaks=300&kept')).error?.code).toBe('navigation_failed');
        await kept('/landing');
        expect((await kept('/download?pauses=1500&kept')).raw_body?.data).toBe('a'.repeat(2000));
      });
      // Nor does another thing the browser shows over a page: the choice of
      // an app for a mail address, there before the file or while it pauses.
      for (const ms of [100, 2000]) {
        await withContext('persona-download-chooser', async (context) => {
          const visit = (path: string, extra_ms = 0) =>
            go(context, named(path), {
              tab: 'crawl',
              capture: { ...NO_CAPTURE, raw: true },
              wait: { until: 'load', extra_ms },
              timeout_ms: 20_000,
            });
          const to = encodeURIComponent('mailto:someone@shop.example');
          await visit(`/leaves?ms=${ms}&to=${to}`, ms < 1000 ? 1000 : 0);
          const paused = await visit(`/download?pauses=5000&chooser=${ms}`);
          expect(paused.error, String(ms)).toMatchObject({ code: 'aborted' });
          expect(paused.raw_body?.data, String(ms)).toBe('a'.repeat(2000));
        });
      }
    }, 150_000);

    it('that breaks off does not end the flow whose click asked for it (F390)', async () => {
      await withContext('persona-download-breaks-flow', async (context) => {
        const onward = (path: string) => `/onward?to=${encodeURIComponent(path)}`;
        const { steps, final } = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named(onward('/download?breaks=300&flow')) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            { action: 'wait_for', ms: 1500 },
            // The hand and the keys are the page's again.
            { action: 'goto', url: named(onward('/landing')) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
          ],
        });
        expect(steps.map((step) => step.error)).toEqual([null, null, null, null, null]);
        expect(final.ok).toBe(true);
        expect(final.result.final_url).toBe(named('/landing'));
        // One a link opens in a tab of its own, and one that breaks off
        // while a tab the page opened is there.
        const more = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named(`/downloads/popup?to=${encodeURIComponent('/landing')}`) },
            { action: 'click', selector: '#file', timeout_ms: 8000 },
            {
              action: 'goto',
              url: named(`/downloads/popup?to=${encodeURIComponent('/download?breaks=100&tab')}`),
            },
            { action: 'click', selector: '#file', timeout_ms: 8000 },
            { action: 'wait_for', ms: 1500 },
            { action: 'goto', url: named(onward('/landing')) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
          ],
        });
        expect(more.steps.map((step) => step.error)).toEqual(more.steps.map(() => null));
        expect(more.final.ok).toBe(true);
        // A page is printed with keys too, and the step before only waited.
        const printed = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named(onward('/download?breaks=300&print')) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            { action: 'wait_for', ms: 1500 },
            { action: 'pdf', options: {} },
          ],
        });
        expect(printed.steps.map((step) => step.error)).toEqual([null, null, null, null]);
        expect(printed.steps.at(-1)?.capture?.pdf).not.toBeNull();
      });
    }, 150_000);

    it('holds a file of a tab the page opened to the limits too, whoever reports it (F225)', async () => {
      await withContext('popup-file', async (context) => {
        const count = async () =>
          (await (
            await fetch(`http://127.0.0.1:${site.port}/downloads/given-up`)
          ).json()) as number;
        for (const reported of [true, false]) {
          if (!reported) {
            // As where the driver knows nothing of the tab: the file is found
            // in the directory, and given up by its name there.
            (
              context as unknown as {
                parts: { context: { removeAllListeners(event: string): void } };
              }
            ).parts.context.removeAllListeners('download');
          }
          const before = await count();
          await context.flow(
            {
              actions: [
                { action: 'goto', url: named('/downloads/popup') },
                { action: 'click', selector: '#file' },
                // Ten megabytes come in some eight seconds.
                { action: 'wait_for', ms: 12_000 },
              ],
              capture: NO_CAPTURE,
            },
            env,
            () => undefined,
          );
          await expect.poll(count, { timeout: 20_000 }).toBe(before + 1);
        }
      });
    });

    it('comes by a click to a page it kept and the site answers `304` for as to that page, and to what a slow redirect leads to (F225, F260)', async () => {
      await withContext('clicked-late', async (context) => {
        const click = (link: string, more: Partial<NavigateRequest> = {}) =>
          follow(context, named(`/guard/link?to=${encodeURIComponent(link)}`), named(link), {
            capture: { ...DOM, raw: true },
            timeout_ms: 30_000,
            behavior: { seed: SEEDS.other },
            ...more,
          });
        const via = (to: string) => `/guard/redirect?to=${encodeURIComponent(to)}`;
        const kept = '/cached/revalidated?id=clicked';
        await go(context, named(kept), { capture: DOM });
        await site.reset();
        const again = await click(kept);
        expect(again).toMatchObject({ error: null, status: 200, final_url: named(kept) });
        expect(again.dom_html).toContain('id="kept"');
        // The browser's own load ends at the redirect, its target seconds later.
        const page = await click(via('/slow?ms=3000'));
        expect(page).toMatchObject({
          error: null,
          status: 200,
          final_url: named('/slow?ms=3000'),
          download: null,
        });
        expect(page.dom_html).toContain('Slow');
        const file = await click(via('/download?late=3000'));
        expect(file).toMatchObject({
          error: { code: 'aborted' },
          status: 200,
          final_url: named('/download?late=3000'),
          raw_body: { data: 'file body' },
          download: { file_name: 'file.bin' },
          missing: [{ what: 'dom_html', reason: 'no_document' }],
        });
      });
    });

    it('names a file as the site does, in any letters, and one without a name by its address (F546)', async () => {
      await withContext('named-files', async (context) => {
        const FILE: CaptureOptions = { ...NO_CAPTURE, raw: true };
        const names: Record<string, string | null | undefined> = {};
        for (const at of [
          '/named-files/header',
          '/named-files/%C3%9Cbersicht.bin',
          '/named-files/',
        ]) {
          const typed = await go(context, named(at), { capture: FILE });
          expect(typed.raw_body?.data, at).toBe('file body');
          names[at] = typed.download?.file_name;
        }
        measured('the names of files', names);
        const { '/named-files/': own, ...given } = names;
        expect(given).toEqual({
          '/named-files/header': 'résumé.bin',
          '/named-files/%C3%9Cbersicht.bin': 'Übersicht.bin',
        });
        // Neither the site nor the address names it: Chrome does, by a word
        // of its own, and Firefox does not.
        expect(own ?? 'none').toMatch(/^[^/]+$/);
      });
    });

    it('comes by a click to a `304` it kept no page for as by its address, straight and behind a redirect (F260)', async () => {
      await withContext('clicked-304', async (context) => {
        for (const how of ['straight', 'redirect']) {
          const at = `/status/not-modified?id=clicked-${how}`;
          const link = how === 'straight' ? at : `/guard/redirect?to=${encodeURIComponent(at)}`;
          const from = named(`/guard/link?to=${encodeURIComponent(link)}`);
          const began = Date.now();
          const clicked = await follow(context, from, named(link), {
            capture: DOM,
            timeout_ms: 30_000,
            behavior: { seed: SEEDS.other },
          });
          expect(clicked, how).toMatchObject({
            status: 304,
            final_url: named(at),
            download: null,
            behavior: { clicks: 1, entry: { outcome: 'arrived', referer: from } },
          });
          expect([null, 'aborted'], how).toContain(clicked.error?.code ?? null);
          expect(clicked.dom_html ?? '', how).not.toContain('the next page');
          expect(clicked.unanswered_url, how).toBeNull();
          expect(Date.now() - began, how).toBeLessThan(20_000);
        }
      });
    });

    it('gives a page the way back brought back what it asks and logs as it is shown, and the page left nothing of it (the review of #119)', async () => {
      const wanted: CaptureOptions = {
        ...NO_CAPTURE,
        xhr: { content_types: ['application/json'], max_bytes: 10_000 },
        console: true,
      };
      await withContext('returns', async (context) => {
        const run = await flow(context, {
          actions: [
            { action: 'goto', url: named('/returns') },
            { action: 'wait_for', ms: 300 },
            { action: 'goto', url: named('/landing') },
            { action: 'back' },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: wanted },
          ],
        });
        const back = run.steps.at(-1)?.capture;
        expect(back?.final_url).toBe(named('/returns'));
        const loaded = named('/api/time?shown=loaded');
        // Chrome brings the page back out of its cache, and the page has
        // what it fetched before too; Camoufox loads it anew.
        const kept = subject.name === 'chromium' ? [named('/api/time?shown=kept')] : [];
        expect(back?.xhr.map((entry) => entry.url)).toEqual([loaded, ...kept]);
        expect(back?.console.length).toBeGreaterThanOrEqual(1 + kept.length);
      });
    });

    it('takes no page whose connection ends half way for one (F516)', async () => {
      await withContext('half-pages', async (context) => {
        const body = { ...DOM, raw: true };
        for (const by of ['length', 'chunks']) {
          const half = await go(context, named(`/half?by=${by}`), { capture: body });
          expect(half.error, by).toMatchObject({ code: 'navigation_failed' });
          // It did answer, and nothing of what came is a page.
          expect(half, by).toMatchObject({
            status: 200,
            final_url: named(`/half?by=${by}`),
            title: null,
            dom_html: null,
            raw_body: null,
          });
          // Soon after the connection ended, not once the time is over.
          expect(half.timing.total_ms, by).toBeLessThan(10_000);

          const whole = await go(context, named(`/half?by=${by}&whole`), { capture: body });
          expect(whole.error, by).toBeNull();
          expect(whole.dom_html, by).toContain('<p id="rest">rest</p>');

          // A click that leads there, and a `goto`, end the flow there.
          const clicked = await flow(context, {
            timeout_ms: 60_000,
            capture: body,
            actions: [
              { action: 'goto', url: named(`/onward?to=${encodeURIComponent(`/half?by=${by}`)}`) },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
              { action: 'wait_for', selector: '#rest', timeout_ms: 8000 },
            ],
          });
          const typed = await flow(context, {
            timeout_ms: 60_000,
            capture: body,
            actions: [{ action: 'goto', url: named(`/half?by=${by}`) }],
          });
          for (const { steps, final } of [clicked, typed]) {
            expect(steps.at(-1)?.error, by).toContain('navigation_failed');
            expect(final.ok, by).toBe(false);
            expect(final.result, by).toMatchObject({
              final_url: named(`/half?by=${by}`),
              dom_html: null,
              raw_body: null,
              error: { code: 'navigation_failed' },
            });
          }
        }
      });
    });

    it('reads a page that goes on loading at once, as often as it is asked (F620)', async () => {
      await withContext('goes-on-loading', async (context) => {
        const to = '/half?by=chunks&stays';
        const { steps } = await flow(context, {
          timeout_ms: 60_000,
          capture: NO_CAPTURE,
          actions: [
            { action: 'goto', url: named(`/onward?to=${encodeURIComponent(to)}`) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            { action: 'wait_for', selector: '#first', timeout_ms: 8000 },
            { action: 'extract', capture: DOM },
            { action: 'extract', capture: DOM },
          ],
        });
        const read = steps.slice(3);
        const said = JSON.stringify(steps);
        expect(read, said).toHaveLength(2);
        for (const { ok, duration_ms, capture } of read) {
          expect(ok, said).toBe(true);
          // It took 10 s in Firefox, which waited for the answer's end.
          expect(duration_ms, said).toBeLessThan(5000);
          expect(capture, said).toMatchObject({ status: 200, final_url: named(to), missing: [] });
          expect(capture?.dom_html, said).toContain('<p id="first">first</p>');
        }
      });
    });

    it('names the address a redirect led to where the page there broke off (F622)', async () => {
      await withContext('half-redirected', async (context) => {
        for (const by of ['length', 'chunks']) {
          const to = named(`/half?by=${by}`);
          const half = await go(
            context,
            named(`/redirect/status?to=${encodeURIComponent(`${to}#part`)}`),
            { capture: { ...DOM, raw: true } },
          );
          expect(half, by).toMatchObject({
            status: 200,
            final_url: to,
            dom_html: null,
            raw_body: null,
            error: { code: 'navigation_failed' },
          });
        }
      });
    });

    it('names redirects that lead round in a circle by the browser’s own word, in a flow too', async () => {
      const circle = named('/redirect/circle');
      const word = subject.name === 'firefox' ? 'NS_ERROR_REDIRECT_LOOP' : 'ERR_TOO_MANY_REDIRECTS';
      await withContext('redirect-circle', async (context) => {
        const visit = await go(context, circle);
        const typed = await flow(context, {
          timeout_ms: 40_000,
          actions: [{ action: 'goto', url: circle }],
        });
        const clicked = await flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: named(`/onward?to=${encodeURIComponent('/redirect/circle')}`) },
            { action: 'click', selector: '#onward' },
            { action: 'wait_for', selector: '#nothing', timeout_ms: 8000 },
          ],
        });
        for (const page of [visit, typed.final.result, clicked.final.result]) {
          expect(page).toMatchObject({
            status: null,
            final_url: circle,
            error: { code: 'navigation_failed', net_error: word },
          });
          expect(page.redirects.length).toBeGreaterThan(10);
        }
      });
    });

    it('lists no redirect for an answer the browser shows as the page, whatever its Location', async () => {
      await withContext('redirect-shown', async (context) => {
        const shown = [named('/redirect/status?code=300'), named('/redirect/status?code=305')];
        if (subject.name === 'chromium') {
          // Firefox asks the page itself again for an empty one.
          shown.push(named('/redirect/empty'));
        }
        for (const address of shown) {
          const page = await go(context, address);
          expect(page, address).toMatchObject({ final_url: address, redirects: [], error: null });
          expect(page.status, address).toBeGreaterThanOrEqual(300);
        }
        const followed = await go(context, named('/redirect/status?code=302'));
        expect(followed.redirects).toEqual([
          { url: named('/redirect/status?code=302'), status: 302, location: '/landing' },
        ]);
      });
    });

    it('takes a head with nothing behind it for no page, and names its status where the browser does (F646)', async () => {
      await withContext('head-alone', async (context) => {
        const asked = named('/half?by=head');
        const result = await go(context, asked, { capture: { ...DOM, raw: true } });
        expect(result).toMatchObject({
          final_url: asked,
          // Firefox itself drops the head of a `2xx` of which no byte came.
          status: subject.name === 'firefox' ? null : 200,
          dom_html: null,
          raw_body: null,
          // Not the proxy's, though Firefox asks it anew with its credentials
          // and names no answer.
          error: {
            code: 'navigation_failed',
            ...(subject.name === 'firefox' ? { net_error: 'NS_ERROR_NET_PARTIAL_TRANSFER' } : {}),
          },
        });
        const type = result.headers.find(({ name }) => name.toLowerCase() === 'content-type');
        expect(type?.value ?? null).toBe(
          subject.name === 'firefox' ? null : 'text/html; charset=utf-8',
        );
      });
    });

    it('says of an error page that broke off what it says of any other (F621)', async () => {
      await withContext('half-errors', async (context) => {
        for (const by of ['length', 'chunks']) {
          const half = await go(context, named(`/half?by=${by}&status=404`), {
            capture: { ...DOM, raw: true },
          });
          if (by === 'chunks' && subject.name === 'firefox') {
            // Firefox itself looks for the last chunk of a `2xx` only, and
            // says that this one ended well: what came is the page.
            expect(half, by).toMatchObject({ status: 404, error: null });
            expect(half.dom_html, by).toContain('<p id="first">first</p>');
            continue;
          }
          expect(half, by).toMatchObject({
            status: 404,
            final_url: named(`/half?by=${by}&status=404`),
            dom_html: null,
            raw_body: null,
            // The words Kage knows it by.
            error: { code: 'navigation_failed', message: 'the page broke off before it was whole' },
          });
        }
      });
    });

    it('says of an empty error answer a click led to no word of a page that broke off (F621)', async () => {
      await withContext('empty-errors', async (context) => {
        const empty = '/status/empty-403';
        const { steps, final } = await flow(context, {
          timeout_ms: 40_000,
          capture: DOM,
          actions: [
            { action: 'goto', url: named(`/onward?to=${encodeURIComponent(empty)}`) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            { action: 'wait_for', selector: '#never', timeout_ms: 8000 },
          ],
        });
        const said = JSON.stringify([steps, final]);
        expect(steps.at(-1)?.error, said).toMatch(/^navigation_failed/);
        expect(final.result, said).toMatchObject({ error: { code: 'navigation_failed' } });
        expect(said).not.toContain('broke off');
      });
    });

    it('reports failures as what they are and keeps what it has', async () => {
      await withContext('failures', async (context) => {
        const slow = await go(context, named('/slow?ms=4000'), { timeout_ms: 1000 });
        expect(slow.error).toMatchObject({ code: 'timeout' });
        expect(slow).toMatchObject({ status: null, dom_html: null });

        const late = await go(context, named('/late'), {
          wait: { until: 'load', selector: '#late' },
          capture: DOM,
        });
        expect(late.error).toBeNull();
        expect(late.dom_html).toContain('<p id="late">here</p>');

        const never = await go(context, named('/landing'), {
          wait: { until: 'load', selector: '#never' },
          timeout_ms: 1500,
          capture: DOM,
        });
        // The page itself arrived: its capture is still returned with the error.
        expect(never.error).toMatchObject({ code: 'timeout' });
        expect(never).toMatchObject({ status: 200, title: 'Landing' });

        const tunnel = await go(context, 'https://tls.kage.test/');
        expect(tunnel.error).toMatchObject({
          code: 'proxy_failed',
          net_error: subject.netErrors.tunnel,
        });
        expect(tunnel.status).toBeNull();

        const download = await go(context, named('/download'));
        expect(download.error).toMatchObject({ code: 'aborted' });

        // A typed address answered with a file, its body asked for: a load
        // broken off in either engine, the tab still on what it showed
        // (nothing of the file in its document), and of the body the
        // file's bytes, never the tab's (F225).
        const saved = await go(context, named('/download?raw'), {
          capture: { ...NO_CAPTURE, dom: true, raw: true },
        });
        expect(saved.error).toMatchObject({ code: 'aborted' });
        expect(saved.dom_html ?? '').not.toContain('file body');
        expect(saved.raw_body?.data).toBe('file body');

        // A `304` to a request that asked for no revalidation, which the
        // browser kept no page for: the wire's `304` and its own fields in
        // both engines, Chrome's broken off as at a `204` (the tab stays on
        // what it showed, which Kage drops) and Camoufox's shown, never a
        // load that failed (QA round three, class-02).
        const unkept = await go(context, named('/status/not-modified?id=parity'), {
          capture: DOM,
        });
        expect(unkept.status).toBe(304);
        expect(unkept.headers.find((header) => header.name.toLowerCase() === 'etag')?.value).toBe(
          '"x"',
        );
        expect([null, 'aborted']).toContain(unkept.error?.code ?? null);
        // The site answered: no address of it went unanswered (flows-04's
        // field; review of #85's rebase).
        expect(unkept.unanswered_url).toBeNull();

        const missing = await go(context, named('/status/404'));
        expect(missing).toMatchObject({ status: 404, error: null });

        const big = await go(context, named('/big.html'), {
          capture: { ...NO_CAPTURE, dom: true, raw: true },
          max_body_bytes: 1001,
        });
        expect(big).toMatchObject({
          dom_truncated: true,
          raw_body: { truncated: true, encoding: 'utf8' },
        });
        expect(Buffer.byteLength(big.dom_html ?? '')).toBeLessThanOrEqual(1001);

        // A flow keeps its pages up to its own bound too: the final page
        // and a step's capture alike (QA round three, extract-04).
        const bounded = await flow(context, {
          actions: [
            { action: 'goto', url: named('/big.html') },
            { action: 'extract', capture: { ...NO_CAPTURE, dom: true, raw: true } },
          ],
          capture: { ...NO_CAPTURE, dom: true, raw: true },
          max_body_bytes: 1001,
        });
        const step = bounded.steps.find((event) => event.action === 'extract')?.capture ?? null;
        for (const [name, page] of [
          ['final', bounded.final.result],
          ['extract', step],
        ] as const) {
          expect(page, name).toMatchObject({
            dom_truncated: true,
            raw_body: { truncated: true, encoding: 'utf8' },
          });
          expect(Buffer.byteLength(page?.dom_html ?? ''), name).toBeLessThanOrEqual(1001);
        }
        const whole = await flow(context, {
          actions: [{ action: 'goto', url: named('/big.html') }],
          capture: { ...NO_CAPTURE, dom: true, raw: true },
        });
        expect(whole.final.result).toMatchObject({
          dom_truncated: false,
          raw_body: { truncated: false },
        });

        const capped = await go(context, named('/'), {
          wait: { until: 'network_idle' },
          capture: {
            ...NO_CAPTURE,
            xhr: { content_types: ['*/*'], max_bytes: 3, max_responses: 2 },
          },
        });
        expect(capped.xhr).toHaveLength(2);
        expect(capped.xhr_dropped).toBe(2);

        const challenge = await go(context, named('/challenge'), {
          capture: DOM,
          challenge_wait_ms: 6000,
        });
        expect(challenge.challenge).toMatchObject({ interstitial: true, resolved: true });
        expect(challenge.dom_html).toContain('Content behind the challenge');
      });
    });

    it('says so when the proxy refuses the persona, and when it is not there', async () => {
      const refused = await withContext(
        'bad-proxy',
        (context) => go(context, named('/landing'), { timeout_ms: 8000, capture: DOM }),
        {
          change: { proxy: { server: proxy.server, username: proxy.username, password: 'wrong' } },
        },
      );
      expect(refused.error).toMatchObject({ code: 'proxy_failed' });
      expect(refused.dom_html ?? '').not.toContain('Landed');
      const dead = await withContext(
        'dead-proxy',
        (context) => go(context, named('/landing'), { timeout_ms: 8000 }),
        { change: { proxy: { server: 'http://127.0.0.1:9', username: 'u', password: 'p' } } },
      );
      expect(dead.error).toMatchObject({
        code: 'proxy_failed',
        net_error: subject.netErrors.deadProxy,
      });
    });

    it('arrives through a link of its site and of another, with the referer of the click, and typed without one', async () => {
      await withContext('entry', async (context) => {
        await site.reset();
        const linked = await follow(context, secure('/'), secure('/listing?page=2'), {
          capture: DOM,
          behavior: { seed: SEEDS.other },
        });
        expect(linked.error).toBeNull();
        expect(linked).toMatchObject({ status: 200, final_url: secure('/listing?page=2') });
        expect(linked.behavior).toMatchObject({
          seed: SEEDS.other,
          profile_id: motorProfile(persona.seed).id,
          clicks: 1,
          entry: {
            outcome: 'arrived',
            from_url: secure('/'),
            referer: secure('/'),
            backs: 0,
          },
        });
        expect(linked.dom_html).toContain(`<p id="referer">${secure('/')}</p>`);
        // The times of the result count from the click, when the target was
        // asked for: its first byte came some milliseconds after it.
        expect(linked.timing.ttfb_ms ?? 0).toBeGreaterThan(1);
        expect(linked.timing.ttfb_ms ?? Number.NaN).toBeLessThanOrEqual(
          linked.timing.load_ms ?? Number.NaN,
        );
        measured('a click on a link', { ttfb_ms: linked.timing.ttfb_ms });
        const arrived = await lastRequest('/listing?page=2');
        expect(headerOf(arrived, 'referer')).toBe(secure('/'));
        expect(headerOf(arrived, 'sec-fetch-site')).toBe('same-origin');
        expect(headerOf(arrived, 'sec-fetch-user')).toBe('?1');
        expect(headerOf(arrived, 'sec-fetch-mode')).toBe('navigate');

        // A page of another site: the link to the target, not to its host.
        const elsewhere = named(
          `/search?q=fixture&r=${encodeURIComponent(secure('/landing'))}&r=${encodeURIComponent(secure('/landing?across'))}`,
        );
        const across = await follow(context, elsewhere, secure('/landing?across'), {
          capture: DOM,
        });
        expect(across.behavior?.entry).toMatchObject({ outcome: 'arrived', from_url: elsewhere });
        expect(across).toMatchObject({ status: 200, title: 'Landing' });
        const acrossSites = await lastRequest('/landing?across');
        // Across sites the browser sends the origin only, and says so.
        expect(headerOf(acrossSites, 'referer')).toBe(named('/'));
        expect(headerOf(acrossSites, 'sec-fetch-site')).toBe('cross-site');
        expect(await askedFor('/landing')).toEqual(['/landing?across']);

        // A page that shows a wall: nothing is clicked on it, nor typed after it.
        const wall = named('/challenge/stuck');
        await go(context, wall, { tab: 'walled', challenge_wait_ms: 1000 });
        const walled = await go(context, secure('/landing?blocked'), {
          tab: 'walled',
          behavior: { entry: { from_url: wall, max_backs: 0 } },
        });
        expect(walled.behavior).toMatchObject({
          clicks: 0,
          entry: { outcome: 'blocked', referer: null, backs: null },
        });
        expect(walled).toMatchObject({ error: { code: 'aborted' }, status: null, dom_html: null });
        expect(await askedFor('/landing?blocked')).toEqual([]);

        const typed = await go(context, secure('/landing?typed'), { behavior: {} });
        expect(typed).toMatchObject({ error: null, behavior: { entry: null } });
        expect(headerOf(await lastRequest('/landing?typed'), 'referer')).toBeNull();
        expect(headerOf(await lastRequest('/landing?typed'), 'sec-fetch-site')).toBe('none');
      });
    });

    it('clicks a link of the page that is open, as its reader would, and loads nothing to start from', async () => {
      await withContext('open-click', async (context) => {
        // An ordinary visit: the page loads, and its reader stays a moment.
        // The pages of one crawl, which names its tab (F96): the next page
        // is clicked on the page the crawl left open in it.
        const visit = (url: string) =>
          go(context, url, {
            tab: 'crawl',
            wait: { until: 'load', selector: 'body[data-ready]' },
            dwell_ms: 1200,
            behavior: { seed: SEEDS.first, wander: true },
          });

        // The control first, in a tab nobody has clicked in: the page is
        // left for a typed address, and has seen nothing of a hand.
        await site.reset();
        expect((await visit(secure('/leave/?run=typed'))).error).toBeNull();
        const typed = await go(context, secure('/landing?from=typed'), {
          tab: 'crawl',
          behavior: { seed: SEEDS.other },
        });
        expect(typed.behavior).toMatchObject({ clicks: 0, entry: null });
        const typedRequest = await lastRequest('/landing?from=typed');
        expect(headerOf(typedRequest, 'referer')).toBeNull();
        expect(headerOf(typedRequest, 'sec-fetch-site')).toBe('none');
        const unclicked = await leaveReport('typed');
        expect(pressesOf(unclicked)).toEqual([]);
        expect(unclicked.activation).toBe(false);
        measured('a page left for a typed address', {
          saw: unclicked.events.map((event) => event.type),
          moves: unclicked.moves,
          activation: unclicked.activation,
        });

        for (const [run, scrolls] of [
          ['next', false],
          ['below', true],
        ] as const) {
          await site.reset();
          const leave = secure(`/leave/?run=${run}`);
          const landing = `/landing?from=${run === 'next' ? 'leave' : 'below'}`;
          const target = secure(landing);
          expect((await visit(leave)).error, run).toBeNull();
          const began = Date.now();
          const next = await go(context, target, {
            tab: 'crawl',
            capture: DOM,
            behavior: {
              seed: SEEDS.other,
              entry: { from_url: leave, max_backs: 0 },
            },
          });
          expect(next.error, run).toBeNull();
          expect(next, run).toMatchObject({ status: 200, final_url: target, title: 'Landing' });
          expect(next.behavior, run).toMatchObject({
            seed: SEEDS.other,
            clicks: 1,
            keys: 0,
            entry: {
              outcome: 'arrived',
              from_url: leave,
              referer: leave,
              backs: 0,
            },
          });
          // What the site received is what a reader's click sends.
          const request = await lastRequest(landing);
          expect(headerOf(request, 'referer'), run).toBe(leave);
          expect(headerOf(request, 'sec-fetch-site'), run).toBe('same-origin');
          expect(headerOf(request, 'sec-fetch-user'), run).toBe('?1');
          expect(headerOf(request, 'sec-fetch-mode'), run).toBe('navigate');
          expect(headerOf(request, 'sec-fetch-dest'), run).toBe('document');
          // Nothing was loaded to start from: the page was asked for once,
          // by the visit before.
          expect(await askedFor('/leave/'), run).toEqual([`/leave/?run=${run}`]);
          // What the page that was left saw of its visitor: the pointer on
          // its way, a button going down and up on the link, a click no
          // script made, and then the end. It was touched, and knows it.
          const left = await leaveReport(run);
          const order = left.events.map((event) => event.type);
          expect(pressesOf(left), run).toEqual([
            ['mousedown', true, run],
            ['mouseup', true, run],
            ['click', true, run],
          ]);
          expect(order.indexOf('click'), run).toBeLessThan(order.indexOf('pagehide'));
          expect(order, run).not.toContain('untrusted-mousemove');
          expect(order, run).not.toContain('keydown');
          expect(left.activation, run).toBe(true);
          expect(left.moves, run).toBeGreaterThan(10);
          if (scrolls) {
            // The link was below the window: the wheel brought it up.
            expect(left.wheels, run).toBeGreaterThan(0);
            expect(left.scrollY, run).toBeGreaterThan(200);
            expect(next.behavior?.notches, run).toBeGreaterThan(0);
          } else {
            expect(left.wheels, run).toBe(0);
            expect(next.behavior?.notches, run).toBe(0);
          }
          // The hand takes its time to get there, and the times of the
          // result count from the click, not from the start of the request.
          const travelled = (request?.at ?? Number.NaN) - began;
          expect(travelled, run).toBeGreaterThan(300);
          expect(next.timing.ttfb_ms ?? Number.NaN, run).toBeLessThan(travelled);
          expect(next.timing.total_ms, run).toBeGreaterThanOrEqual(travelled);
          measured('a click on the open page', {
            link: run,
            request_after_ms: travelled,
            ttfb_ms: next.timing.ttfb_ms,
            saw: order,
            moves: left.moves,
            wheels: left.wheels,
            activation: left.activation,
            click_to_pagehide_ms:
              (left.events.find((event) => event.type === 'pagehide')?.t ?? Number.NaN) -
              (left.events.find((event) => event.type === 'click')?.t ?? Number.NaN),
          });
        }
      });
    });

    it('clicks a link the reader has scrolled past once the page rests from the wheel (F66)', async () => {
      await withContext('read-click', async (context) => {
        // The crawl's case: the persona read the page down to its end, and
        // its next page is a link at the top, above the window now. The
        // wheel brings it back, and the page glides there; the hand goes
        // to the link once it rests, never where it glided past.
        await site.reset();
        const leave = secure('/leave/?run=next');
        const read = await go(context, leave, {
          tab: 'crawl',
          wait: { until: 'load', selector: 'body[data-ready]' },
          dwell_ms: 600,
          behavior: { seed: SEEDS.first, scroll_depth: 1, patience_ms: 20_000, wander: true },
        });
        expect(read.error).toBeNull();
        expect(read.behavior?.notches).toBeGreaterThan(0);
        const target = secure('/landing?from=leave');
        const next = await go(context, target, {
          tab: 'crawl',
          capture: DOM,
          behavior: {
            seed: SEEDS.other,
            entry: { from_url: leave, max_backs: 0 },
          },
        });
        expect(next.error).toBeNull();
        expect(next).toMatchObject({ status: 200, final_url: target, title: 'Landing' });
        expect(next.behavior).toMatchObject({
          clicks: 1,
          keys: 0,
          entry: { outcome: 'arrived', referer: leave, backs: 0 },
        });
        // The wheel went back up, and the press and the click were on the
        // link itself.
        expect(next.behavior?.notches).toBeGreaterThan(0);
        const left = await leaveReport('next');
        expect(pressesOf(left)).toEqual([
          ['mousedown', true, 'next'],
          ['mouseup', true, 'next'],
          ['click', true, 'next'],
        ]);
        expect(left.activation).toBe(true);
        measured('a click on a link the reader scrolled past', {
          read_notches: read.behavior?.notches,
          back_notches: next.behavior?.notches,
          scroll_y_when_left: left.scrollY,
          wheels: left.wheels,
          moves: left.moves,
        });
      });
    });

    it('clicks a link at the top edge of the window of a page at its end (F164)', async () => {
      await withContext('read-edge', async (context) => {
        // The page is opened at its end (its #end), which leaves its link
        // about 4 pixels below the top of the window whatever the window's
        // height: the wheel down moves nothing there, the wheel up brings
        // the link in. Until F164 the hand flicked down three times and
        // gave up, and the link was not clicked.
        await site.reset();
        const edge = secure('/leave/edge?run=edge');
        const read = await go(context, `${edge}#end`, {
          tab: 'crawl',
          wait: { until: 'load', selector: 'body[data-ready]' },
          dwell_ms: 600,
          behavior: { seed: SEEDS.first, scroll_depth: 0, wander: false },
        });
        expect(read.error).toBeNull();
        const target = secure('/landing?from=edge');
        const next = await go(context, target, {
          tab: 'crawl',
          capture: DOM,
          behavior: {
            seed: SEEDS.other,
            entry: { from_url: edge, max_backs: 0 },
          },
        });
        expect(next.error).toBeNull();
        expect(next).toMatchObject({ status: 200, final_url: target, title: 'Landing' });
        expect(next.behavior).toMatchObject({
          clicks: 1,
          keys: 0,
          entry: { outcome: 'arrived', referer: edge, backs: 0 },
        });
        const left = await leaveReport('edge');
        expect(pressesOf(left)).toEqual([
          ['mousedown', true, 'edge'],
          ['mouseup', true, 'edge'],
          ['click', true, 'edge'],
        ]);
        measured('a click on a link at the top edge of a page read to its end', {
          read_notches: read.behavior?.notches,
          back_notches: next.behavior?.notches,
          scroll_y_when_left: left.scrollY,
        });
      });
    });

    it('goes back in the tab to the page that holds the link and clicks there, at no cost to the site', async () => {
      const articles = secure('/site/articles');
      const from = (page: string, backs = 0): Entry => ({ from_url: page, max_backs: backs });
      await withContext('back-click', async (context) => {
        await site.reset();
        // The pages of one crawl share the tab the crawl names (F96).
        const tab = 'crawl';
        expect(
          (await go(context, articles, { tab, dwell_ms: 600, behavior: { seed: SEEDS.first } }))
            .error,
        ).toBeNull();
        const first = await go(context, secure('/site/a'), {
          tab,
          behavior: { seed: SEEDS.first, entry: from(articles) },
        });
        expect(first.behavior?.entry).toMatchObject({
          outcome: 'arrived',
          referer: articles,
          backs: 0,
        });

        // The next article is linked from the page before: one entry back.
        const began = Date.now();
        const second = await go(context, secure('/site/b'), {
          tab,
          capture: DOM,
          behavior: { seed: SEEDS.other, entry: from(articles, 3) },
        });
        expect(second.error).toBeNull();
        expect(second).toMatchObject({
          status: 200,
          final_url: secure('/site/b'),
          title: 'The second article',
        });
        // Alt and the left arrow once, then one click.
        expect(second.behavior).toMatchObject({
          clicks: 1,
          keys: 2,
          entry: {
            outcome: 'arrived',
            from_url: articles,
            referer: articles,
            backs: 1,
          },
        });
        const request = await lastRequest('/site/b');
        expect(headerOf(request, 'referer')).toBe(articles);
        expect(headerOf(request, 'sec-fetch-site')).toBe('same-origin');
        expect(headerOf(request, 'sec-fetch-user')).toBe('?1');
        // The page that came back came out of the browser: the site was
        // asked for it once, when it was first read.
        expect(await askedFor('/site/')).toEqual(['/site/articles', '/site/a', '/site/b']);
        measured('back, then a click', {
          backs: 1,
          request_after_ms: (request?.at ?? Number.NaN) - began,
          ttfb_ms: second.timing.ttfb_ms,
          asked: await askedFor('/site/'),
        });

        // Two entries back: on to the home page by the navigation, and
        // from there the third article is linked two pages ago.
        const home = await go(context, secure('/site/'), {
          tab,
          behavior: { seed: SEEDS.first, entry: from(secure('/site/b')) },
        });
        expect(home.behavior?.entry).toMatchObject({ outcome: 'arrived', backs: 0 });
        const startedTwo = Date.now();
        const third = await go(context, secure('/site/c'), {
          tab,
          behavior: { seed: SEEDS.other, entry: from(articles, 3) },
        });
        expect(third).toMatchObject({ status: 200, title: 'The third article', error: null });
        expect(third.behavior).toMatchObject({
          clicks: 1,
          keys: 4,
          entry: { outcome: 'arrived', referer: articles, backs: 2 },
        });
        expect(headerOf(await lastRequest('/site/c'), 'referer')).toBe(articles);
        expect(await askedFor('/site/')).toEqual([
          '/site/articles',
          '/site/a',
          '/site/b',
          '/site/',
          '/site/c',
        ]);
        measured('back, then a click', {
          backs: 2,
          request_after_ms: ((await lastRequest('/site/c'))?.at ?? Number.NaN) - startedTwo,
          ttfb_ms: third.timing.ttfb_ms,
        });

        // No further back than it may: the listing is two entries back
        // again, and one is allowed. The browser says so beforehand, so
        // nothing moves, no key is pressed, and nothing is asked for.
        const about = await go(context, secure('/site/about'), {
          tab,
          behavior: { seed: SEEDS.first, entry: from(secure('/site/c')) },
        });
        expect(about.behavior?.entry).toMatchObject({ outcome: 'arrived', backs: 0 });
        const before = await askedFor('/site/');
        const tooFar = await go(context, secure('/site/dup-1'), {
          tab,
          behavior: { seed: SEEDS.other, entry: from(articles, 1) },
        });
        expect(tooFar.error).toBeNull();
        expect(tooFar.behavior).toMatchObject({
          clicks: 0,
          keys: 0,
          moves: 0,
          entry: { outcome: 'fell_back', referer: null, backs: null },
        });
        expect(await askedFor('/site/')).toEqual([...before, '/site/dup-1']);
        // The tab went nowhere before the address was typed: the page that
        // was open is one entry back.
        const still = await go(context, secure('/site/private'), {
          tab,
          behavior: { seed: SEEDS.first, entry: from(secure('/site/about'), 1) },
        });
        expect(still.behavior?.entry).toMatchObject({
          outcome: 'arrived',
          referer: secure('/site/about'),
          backs: 1,
        });
      });

      // A page of another origin: the browser does not name its entry to
      // the page that is open, so the persona goes and looks, one entry at
      // a time, and only because this tab has shown that page.
      await withContext('back-click-origins', async (context) => {
        await site.reset();
        const elsewhere = `http://other.localhost:${site.port}/site/a`;
        const tab = 'crawl';
        expect((await go(context, articles, { tab })).error).toBeNull();
        expect((await go(context, elsewhere, { tab })).error).toBeNull();
        const back = await go(context, secure('/site/b'), {
          tab,
          behavior: { seed: SEEDS.other, entry: from(articles, 2) },
        });
        expect(back).toMatchObject({ status: 200, title: 'The second article', error: null });
        expect(back.behavior).toMatchObject({
          clicks: 1,
          keys: 2,
          entry: { outcome: 'arrived', referer: articles, backs: 1 },
        });
        expect(await askedFor('/site/')).toEqual(['/site/articles', '/site/a', '/site/b']);
      });
    });

    it('types the address when the tab does not hold the page, or the page no link', async () => {
      const a = secure('/site/a');
      const b = secure('/site/b');
      const notes = secure('/site/a/notes');
      const from = (page: string, backs = 0): Entry => ({ from_url: page, max_backs: backs });
      await withContext('open-missing', async (context) => {
        await site.reset();
        // The pages of one crawl share the tab the crawl names (F96).
        const tab = 'crawl';
        expect((await go(context, a, { tab })).error).toBeNull();

        // The tab never showed the listing. Nothing moves, and the address
        // is typed: on the wire a typed navigation like any other.
        const typed = await go(context, b, {
          tab,
          behavior: { seed: SEEDS.first, entry: from(secure('/site/articles'), 3) },
        });
        expect(typed).toMatchObject({ status: 200, error: null, final_url: b });
        expect(typed.behavior).toMatchObject({
          clicks: 0,
          keys: 0,
          moves: 0,
          entry: {
            outcome: 'fell_back',
            from_url: secure('/site/articles'),
            referer: null,
            backs: null,
          },
        });
        expect(await askedFor('/site/')).toEqual(['/site/a', '/site/b']);
        const request = await lastRequest('/site/b');
        expect(headerOf(request, 'referer')).toBeNull();
        expect(headerOf(request, 'sec-fetch-site')).toBe('none');
        expect(headerOf(request, 'sec-fetch-user')).toBe('?1');

        // The page that links to the notes is one entry back, and nobody
        // said the persona may go back: it does not.
        const stayed = await go(context, notes, {
          tab,
          behavior: { seed: SEEDS.first, entry: from(a) },
        });
        expect(stayed.error).toBeNull();
        expect(stayed.behavior).toMatchObject({
          clicks: 0,
          keys: 0,
          entry: { outcome: 'fell_back', backs: null },
        });
        expect(headerOf(await lastRequest('/site/a/notes'), 'referer')).toBeNull();

        // The open page is the page named, and holds no link to the target.
        const tall = secure('/site/tall');
        const linkless = await go(context, tall, {
          tab,
          behavior: { seed: SEEDS.first, entry: from(notes) },
        });
        expect(linkless).toMatchObject({ status: 200, error: null });
        expect(linkless.behavior).toMatchObject({
          clicks: 0,
          keys: 0,
          entry: { outcome: 'fell_back', referer: null, backs: 0 },
        });
        expect(headerOf(await lastRequest('/site/tall'), 'referer')).toBeNull();
        expect(headerOf(await lastRequest('/site/tall'), 'sec-fetch-site')).toBe('none');

        // A page three entries back that holds no link to the target either:
        // the persona goes back to it, finds none, and types.
        const third = secure('/site/c');
        const afterBack = await go(context, third, {
          tab,
          behavior: { seed: SEEDS.first, entry: from(a, 3) },
        });
        expect(afterBack).toMatchObject({ status: 200, error: null, title: 'The third article' });
        expect(afterBack.behavior).toMatchObject({
          clicks: 0,
          keys: 6,
          entry: { outcome: 'fell_back', referer: null, backs: 3 },
        });
        expect(headerOf(await lastRequest('/site/c'), 'referer')).toBeNull();
        expect(headerOf(await lastRequest('/site/c'), 'sec-fetch-site')).toBe('none');
        // Going back cost the site nothing: every page was asked for once.
        expect(await askedFor('/site/')).toEqual([
          '/site/a',
          '/site/b',
          '/site/a/notes',
          '/site/tall',
          '/site/c',
        ]);
      });
    });

    it('does not click what its reader could not, and calls no page what is none: links under something else, for another tab, answered by the page itself, to a file', async () => {
      await withContext('open-odd', async (context) => {
        const odd = (run: string) => secure(`/leave/odd?run=${run}`);
        const attempt = async (run: string, landing: string, seed: string = SEEDS.first) => {
          await site.reset();
          // A bare load: until the entry, the page sees no hand at all. The
          // two are a crawl's, in the tab it names (F96).
          expect((await go(context, odd(run), { tab: 'crawl' })).error, run).toBeNull();
          const began = Date.now();
          const result = await go(context, secure(landing), {
            tab: 'crawl',
            behavior: { seed, entry: { from_url: odd(run), max_backs: 0 } },
          });
          return { result, took: Date.now() - began };
        };
        /** That the address was typed after all, once. */
        const typedOnce = async (landing: string) => {
          expect(await askedFor(landing)).toEqual([landing]);
          expect(headerOf(await lastRequest(landing), 'referer')).toBeNull();
          expect(headerOf(await lastRequest(landing), 'sec-fetch-site')).toBe('none');
        };

        // A link that runs over the end of a line is clicked on one of its
        // lines, not in the rectangle around them, which holds other text;
        // wherever on it the hand of either seed aims.
        for (const seed of [SEEDS.first, SEEDS.other]) {
          const wrapped = await attempt('wrapped', '/landing?from=wrapped', seed);
          expect(wrapped.result.error, seed).toBeNull();
          expect(wrapped.result.behavior?.entry, seed).toMatchObject({
            outcome: 'arrived',
            referer: odd('wrapped'),
            backs: 0,
          });
          expect(pressesOf(await leaveReport('wrapped')), seed).toEqual([
            ['mousedown', true, 'wrapped'],
            ['mouseup', true, 'wrapped'],
            ['click', true, 'wrapped'],
          ]);
        }

        // Something lies over the link. The hand goes there, sees that it
        // would click something else, and does not click.
        const covered = await attempt('covered', '/landing?from=covered');
        expect(covered.result.error).toBeNull();
        expect(covered.result.behavior).toMatchObject({
          clicks: 0,
          entry: { outcome: 'fell_back', referer: null, backs: null },
        });
        expect(covered.result.behavior?.moves).toBeGreaterThan(0);
        await typedOnce('/landing?from=covered');
        const underCover = await leaveReport('covered');
        expect(pressesOf(underCover)).toEqual([]);
        expect(underCover.moves).toBeGreaterThan(5);

        // A link that opens another tab is none for this one: the hand
        // stays where it is, and no tab is opened.
        const otherTab = await attempt('tab', '/landing?from=tab');
        expect(otherTab.result.error).toBeNull();
        expect(otherTab.result.behavior).toMatchObject({
          clicks: 0,
          moves: 0,
          entry: { outcome: 'fell_back' },
        });
        await typedOnce('/landing?from=tab');
        expect(pressesOf(await leaveReport('tab'))).toEqual([]);

        // A page that answers the click itself, with another address and
        // no document. The click was a click; no page came of it, and the
        // wait for one ends soon, not after the quarter minute a document
        // is given. The address is typed then.
        const soft = await attempt('soft', '/landing?from=soft');
        expect(soft.result).toMatchObject({ status: 200, error: null, title: 'Landing' });
        expect(soft.result.behavior).toMatchObject({
          clicks: 1,
          entry: { outcome: 'fell_back', referer: null, backs: null },
        });
        expect(soft.took).toBeLessThan(10_000);
        await typedOnce('/landing?from=soft');
        expect(pressesOf(await leaveReport('soft')).at(-1)).toEqual(['click', true, 'soft']);
        measured('a link the page answers itself', { took_ms: soft.took });

        // A link the browser answers by saving a file. The click was a
        // click and was answered, and the page that was open is still the
        // page: the result is of no page, not of that one under the
        // address of the file (which is what both drivers report). Nothing
        // is typed after it either.

        // A link the site answers with no content (204, 205): the answer's
        // status is the result's, the page was come to by the click, no
        // file was saved, and the click's wait ends at once (crawl-02: no
        // status and `download`).
        for (const status of [204, 205]) {
          const empty = await attempt(`nc${status}`, `/no-content?status=${status}`);
          expect(empty.result.error, String(status)).toMatchObject({ code: 'aborted' });
          expect(empty.result.status, String(status)).toBe(status);
          // The answer's address, and nothing of the page the tab still
          // shows: not its address, title or document.
          expect(empty.result, String(status)).toMatchObject({
            final_url: secure(`/no-content?status=${status}`),
            title: null,
            dom_html: null,
          });
          expect(empty.result.behavior, String(status)).toMatchObject({
            clicks: 1,
            entry: { outcome: 'arrived', referer: odd(`nc${status}`), backs: 0 },
          });
          expect(empty.took, String(status)).toBeLessThan(10_000);
          expect(await askedFor('/no-content'), String(status)).toEqual([
            `/no-content?status=${status}`,
          ]);
        }

        // The same after going back to the page: Chrome heard the 204 as
        // the document's answer and waited for a load until the request's
        // budget, and the item failed `timeout` (crawl-02).
        await site.reset();
        expect((await go(context, odd('back'), { tab: 'crawl' })).error).toBeNull();
        const fromOdd = { seed: SEEDS.first, entry: { from_url: odd('back'), max_backs: 3 } };
        const away = await go(context, secure('/landing?from=wrapped'), {
          tab: 'crawl',
          behavior: fromOdd,
        });
        expect(away.error).toBeNull();
        const backBegan = Date.now();
        const back = await go(context, secure('/no-content?status=204'), {
          tab: 'crawl',
          behavior: fromOdd,
        });
        expect(back.error).toMatchObject({ code: 'aborted' });
        expect(back.status).toBe(204);
        expect(back).toMatchObject({ final_url: secure('/no-content?status=204'), title: null });
        expect(back.behavior).toMatchObject({ clicks: 1, entry: { outcome: 'arrived', backs: 1 } });
        expect(Date.now() - backBegan).toBeLessThan(15_000);
        expect(await askedFor('/no-content')).toEqual(['/no-content?status=204']);

        // A link sent on by a redirect to no content, which comes late:
        // the same, under the address of the answer (crawl-02).
        await site.reset();
        expect((await go(context, odd('via'), { tab: 'crawl' })).error).toBeNull();
        const viaBegan = Date.now();
        const via = await go(context, secure('/no-content/after-redirect?delay=600'), {
          tab: 'crawl',
          behavior: { seed: SEEDS.first, entry: { from_url: odd('via'), max_backs: 0 } },
        });
        expect(via.error).toMatchObject({ code: 'aborted' });
        expect(via).toMatchObject({
          status: 204,
          title: null,
          final_url: secure('/no-content?status=204&via=redirect&delay=600'),
        });
        expect(via.behavior).toMatchObject({ clicks: 1, entry: { outcome: 'arrived', backs: 0 } });
        expect(Date.now() - viaBegan).toBeLessThan(10_000);
        expect(await askedFor('/no-content')).toEqual([
          '/no-content/after-redirect?delay=600',
          '/no-content?status=204&via=redirect&delay=600',
        ]);

        // The same after going back to the page, where Chrome waited for a
        // load of the redirect's target until the budget.
        await site.reset();
        expect((await go(context, odd('viaback'), { tab: 'crawl' })).error).toBeNull();
        const fromViaBack = {
          seed: SEEDS.first,
          entry: { from_url: odd('viaback'), max_backs: 3 },
        };
        const awayAgain = await go(context, secure('/landing?from=wrapped'), {
          tab: 'crawl',
          behavior: fromViaBack,
        });
        expect(awayAgain.error).toBeNull();
        const viaBackBegan = Date.now();
        const viaBack = await go(context, secure('/no-content/after-redirect?delay=600'), {
          tab: 'crawl',
          behavior: fromViaBack,
        });
        expect(viaBack.error).toMatchObject({ code: 'aborted' });
        expect(viaBack).toMatchObject({
          status: 204,
          title: null,
          final_url: secure('/no-content?status=204&via=redirect&delay=600'),
        });
        expect(viaBack.behavior).toMatchObject({
          clicks: 1,
          entry: { outcome: 'arrived', backs: 1 },
        });
        expect(Date.now() - viaBackBegan).toBeLessThan(15_000);

        const file = await attempt('file', '/download?from=odd');
        expect(file.result.error).toMatchObject({ code: 'aborted' });
        expect(file.result).toMatchObject({
          download: { file_name: 'file.bin' },
          title: null,
          final_url: secure('/download?from=odd'),
        });
        expect(file.result.behavior).toMatchObject({ clicks: 1, entry: null });
        // The download ends the click at once, whatever the driver reports
        // of its response; Chrome waited out the budget before (F120).
        expect(file.took).toBeLessThan(15_000);
        expect(await askedFor('/download')).toEqual(['/download?from=odd']);
        expect(headerOf(await lastRequest('/download?from=odd'), 'referer')).toBe(odd('file'));
        // Left, the page says what it saw.
        await go(context, secure('/landing?from=elsewhere'), { tab: 'crawl' });
        expect(pressesOf(await leaveReport('file')).at(-1)).toEqual(['click', true, 'file']);
      });
    });

    it('lists the links of a document, with whether a reader can see each and whether it is furniture', async () => {
      const LINKS: CaptureOptions = { ...NO_CAPTURE, links: true };
      const link = (url: string, text: string, more: Partial<PageLink> = {}): PageLink => ({
        url,
        text,
        rel: [],
        visible: true,
        furniture: false,
        ...more,
      });
      await withContext('links', async (context) => {
        const home = await go(context, named('/site/'), { capture: LINKS });
        expect(home.error).toBeNull();
        expect(home.links_truncated).toBe(false);
        // In the order of the document, a link that occurs twice listed
        // twice; no mail address and no script. The navigation is
        // furniture; the five traps are in the document and before no
        // reader's eyes: by an inline style, by the hidden attribute of
        // what holds it, by a class of the style sheet, by a place off the
        // canvas, by a holder that is transparent.
        expect(home.links).toEqual([
          link(named('/site/'), 'Home', { furniture: true }),
          link(named('/site/articles'), 'Articles', { furniture: true }),
          link(named('/site/about'), 'About', { furniture: true }),
          link(named('/site/articles'), 'All articles'),
          link(named('/site/a?utm_source=home&utm_medium=fixture'), 'This week: the first article'),
          link(named('/site/about#team'), 'Who writes here'),
          link(named('/site/tall'), 'The long read'),
          link('http://offsite.example.test/hello', 'A friend of the house'),
          link(named('/site/files/report.pdf'), 'The yearly report'),
          link(named('/site/trap'), 'Do not follow', { visible: false }),
          link(named('/site/trap?from=hidden'), 'Nor this', { visible: false }),
          link(named('/site/trap?from=class'), 'Nor this one', { visible: false }),
          link(named('/site/trap?from=offstage'), 'Nor this one', { visible: false }),
          link(named('/site/trap?from=clear'), 'Nor this one', { visible: false }),
        ]);

        // Every way a link is in a document, and what it carries.
        const detail = await go(context, named('/links'), { capture: LINKS });
        const told = (detail.links ?? []).map((each) => [
          each.url.replace(named('/links'), ''),
          each.visible,
          each.furniture,
        ]);
        expect(told).toEqual([
          ['/header', true, true],
          // The role decides as the element does, however it is written.
          ['/role', true, true],
          ['/plain', true, false],
          ['/rel', true, false],
          // An anchor around a block has no box of its own, and one a reader sees.
          ['/block', true, false],
          ['/image', true, false],
          // No text and no box: nothing to see, nothing to click.
          ['/empty', false, false],
          ['/long', true, false],
          ['/pair', true, false],
          ['/blank', true, false],
          // Hidden with what holds it; shown again inside what is hidden.
          ['/veiled', false, false],
          ['/unveiled', true, false],
          // Transparent with what holds it, and by itself.
          ['/faded', false, false],
          ['/self-faded', false, false],
          ['/collapsed', false, false],
          // Above the canvas no reader scrolls; to the right the page does.
          ['/above', false, false],
          ['/far-right', true, false],
          // A link to the page itself, and one to a place on it.
          ['', true, false],
          ['#top', true, false],
          ['/drawn', true, false],
          ['/aside', true, true],
          ['/footer', true, true],
        ]);
        const detailOf = (name: string) =>
          (detail.links ?? []).find((each) => each.url === named(`/links/${name}`));
        // White space collapsed; the tokens of rel in lower case.
        expect(detailOf('plain')).toMatchObject({ text: 'A plain link', rel: [] });
        expect(detailOf('rel')).toMatchObject({
          text: 'one with a rel',
          rel: ['nofollow', 'noopener', 'ugc'],
        });
        expect(detailOf('image')?.text).toBe('');
        // At most 200 characters, and never half of one.
        expect(detailOf('long')?.text).toBe('word '.repeat(40).trim());
        expect(detailOf('pair')?.text).toBe('x'.repeat(199));
        expect(detailOf('drawn')?.text).toBe('Drawn');

        // No more than the contract holds, and it says when there were more.
        const full = await go(context, named('/links?many=4978'), { capture: LINKS });
        expect(full.links).toHaveLength(5000);
        expect(full.links_truncated).toBe(false);
        expect(full.links?.at(-1)?.url).toBe(named('/links/n/4977'));
        const over = await go(context, named('/links?many=4979'), { capture: LINKS });
        expect(over.links).toHaveLength(5000);
        expect(over.links_truncated).toBe(true);
        expect(over.links?.at(-1)?.url).toBe(named('/links/n/4977'));

        // Not asked for, not there; and of a page that did not arrive there are none.
        const unasked = await go(context, named('/site/'), { capture: DOM });
        expect(unasked).toMatchObject({ links: null, links_truncated: false });
        const failed = await go(context, named('/slow?ms=4000'), {
          capture: LINKS,
          timeout_ms: 1000,
        });
        expect(failed.error).toMatchObject({ code: 'timeout' });
        expect(failed).toMatchObject({ links: null, links_truncated: false });

        // A capture of a flow lists them the same way.
        const run = await flow(context, {
          actions: [
            { action: 'goto', url: named('/site/a') },
            { action: 'extract', capture: LINKS },
            { action: 'extract', capture: DOM },
          ],
        });
        expect(run.steps.filter((step) => !step.ok)).toEqual([]);
        expect(run.steps[1]?.capture?.links?.map((each) => each.url)).toEqual(
          ['/site/', '/site/articles', '/site/about', '/site/a/notes'].map(named),
        );
        expect(run.steps[2]?.capture).toMatchObject({ links: null, links_truncated: false });
        expect(run.final.result).toMatchObject({ links: null, links_truncated: false });
      });
    });

    it('leaves a long page when its patience is used up, and no two of them after the same time', async () => {
      await withContext('patience', async (context) => {
        await site.reset();
        const tall = named('/site/tall');
        const visit = async (
          url: string,
          behavior: NonNullable<NavigateRequest['behavior']>,
          change: Partial<NavigateRequest> = {},
        ) => {
          const began = Date.now();
          // One reader's visits, in one tab: each page is left by the next
          // navigation and says how far it was read (F96).
          const result = await go(context, url, {
            tab: 'reader',
            dwell_ms: 2000,
            timeout_ms: 6000,
            ...change,
            behavior: { seed: SEEDS.first, wander: false, ...behavior },
          });
          return { result, behavior: result.behavior, took: Date.now() - began };
        };
        /** How far the tall page says it was read, for each time it was left. */
        const told = async () =>
          (await site.reports())
            .filter((report) => report['page'] === 'tall')
            .map(
              (report) =>
                Number(report['scrollY']) /
                (Number(report['scrollHeight']) - Number(report['innerHeight'])),
            );

        // A page of a dozen windows, and five seconds of patience for it.
        // The budget of the request (six seconds) is for reaching the page:
        // the visit takes the patience and the dwell, which is more.
        const short = await visit(tall, { scroll_depth: 0.9, patience_ms: 5000 });
        measured('patience, the first visit', { took_ms: short.took, behavior: short.behavior });
        expect(short.result.error).toBeNull();
        expect(short.behavior).toMatchObject({
          patience_ms: 5000,
          scroll_ended_by: 'patience',
          dwell_ms: 2000,
        });
        expect(short.behavior?.notches).toBeGreaterThan(0);
        expect(short.behavior?.scroll_reached).toBeGreaterThan(0.005);
        expect(short.behavior?.scroll_reached).toBeLessThan(0.6);
        expect(short.took).toBeGreaterThanOrEqual(5000 + 2000);
        expect(short.took).toBeLessThan(5000 + 2000 + 4500);

        // Another patience, another moment: the page is left four seconds later.
        const long = await visit(tall, { scroll_depth: 0.9, patience_ms: 9000 });
        expect(long.behavior).toMatchObject({
          patience_ms: 9000,
          scroll_ended_by: 'patience',
          dwell_ms: 2000,
        });
        expect(long.took).toBeGreaterThanOrEqual(9000 + 2000);
        expect(long.took).toBeLessThan(9000 + 2000 + 4500);
        expect(long.took - short.took).toBeGreaterThan(2500);
        expect(long.behavior?.notches).toBeGreaterThan(0);
        expect(long.behavior?.scroll_reached).toBeGreaterThan(0.005);
        expect(long.behavior?.scroll_reached).toBeLessThan(0.75);

        // Without a patience the budget of the request ends the scrolling,
        // as one without patience, and the result says that it did.
        const budgeted = await visit(
          tall,
          { scroll_depth: 0.9 },
          { timeout_ms: 9000, dwell_ms: 1000 },
        );
        expect(budgeted.result.error).toBeNull();
        expect(budgeted.behavior).toMatchObject({ patience_ms: null, scroll_ended_by: 'budget' });
        expect(budgeted.behavior?.scroll_reached).toBeGreaterThan(0);
        expect(budgeted.behavior?.scroll_reached).toBeLessThan(0.6);
        expect(budgeted.took).toBeLessThan(9000);

        // A page that is read to its depth long before the patience ends
        // is left then: the patience is a bound, not a time to sit out.
        const read = await visit(
          named('/leave/?run=patient'),
          { scroll_depth: 0.9, patience_ms: 60_000 },
          { dwell_ms: 300, timeout_ms: 30_000 },
        );
        expect(read.behavior).toMatchObject({ patience_ms: 60_000, scroll_ended_by: 'depth' });
        expect(read.behavior?.scroll_reached).toBeGreaterThan(0.8);
        expect(read.took).toBeLessThan(40_000);
        // A page that ends inside its window has nothing to scroll.
        const whole = await visit(
          named('/landing'),
          { scroll_depth: 0.9, patience_ms: 20_000 },
          { dwell_ms: 300 },
        );
        expect(whole.behavior).toMatchObject({
          patience_ms: 20_000,
          scroll_ended_by: 'page',
          scroll_reached: 1,
          notches: 0,
        });
        expect(whole.took).toBeLessThan(8000);
        // And where no scrolling was asked for, none is reported.
        const unscrolled = await visit(named('/landing'), { patience_ms: 4000 }, { dwell_ms: 300 });
        expect(unscrolled.behavior).toMatchObject({
          patience_ms: 4000,
          scroll_reached: null,
          scroll_ended_by: null,
        });

        // The long page itself says how far it was read when it was left,
        // each of the three times: what the result reports is what it saw.
        const reached = [short, long, budgeted].map((each) => each.behavior?.scroll_reached ?? -1);
        const seen = await told();
        expect(seen).toHaveLength(3);
        for (const [index, share] of seen.entries()) {
          expect(Math.abs(share - (reached[index] ?? -1)), `visit ${index}`).toBeLessThan(0.005);
        }
        measured('patience on a long page', {
          took_ms: [short.took, long.took, budgeted.took],
          reached,
          page_said: seen,
          ended_by: [short, long, budgeted].map((each) => each.behavior?.scroll_ended_by),
          notches: [short, long, budgeted].map((each) => each.behavior?.notches),
        });
      });
    });

    it('scrolls, dwells and wanders like a person when a navigation asks for it', async () => {
      const result = await withContext('behavior', async (context) => {
        // The recorder publishes every quarter of a second; the capture at
        // the end of the dwell reads what it published. (A flow after the
        // navigation would read a fresh tab, F96.)
        const page = await go(context, named('/input/'), {
          wait: { until: 'load', selector: 'body[data-ready]' },
          capture: DOM,
          dwell_ms: 5200,
          timeout_ms: 120_000,
          behavior: { seed: SEEDS.first, scroll_depth: 0.35, wander: true },
        });
        return { page, report: inputReportOf(page.dom_html) };
      });
      const { behavior } = result.page;
      expect(behavior).toMatchObject({ seed: SEEDS.first, entry: null, clicks: 0, keys: 0 });
      expect(behavior?.notches).toBeGreaterThanOrEqual(3);
      expect(behavior?.dwell_ms).toBeGreaterThanOrEqual(5000);
      const statistics = inputStatistics(result.report);
      measured('a wheel on a page', {
        behavior,
        window: result.report.window,
        events: kinds(result.report.events),
        wheel: statistics.wheel,
        scroll_events: statistics.scrollEvents,
      });
      expect(statistics.untrusted).toBe(0);
      // A wheel turns by the browser's own notch, and the page glides.
      // Chrome hands a page two notches of one frame as one event of twice
      // the size; the distance per notch is what both browsers agree on.
      const notches = behavior?.notches ?? 0;
      expect(statistics.wheel.count).toBeLessThanOrEqual(notches);
      expect(statistics.wheel.count).toBeGreaterThanOrEqual(notches / 2);
      expect(statistics.wheel.modes).toEqual([0]);
      expect(statistics.wheel.total / notches).toBeGreaterThanOrEqual(90);
      expect(statistics.wheel.total / notches).toBeLessThanOrEqual(130);
      expect(statistics.scrollEvents).toBeGreaterThan(statistics.wheel.count);
      const reached = result.report.window.scroll_top;
      const scrollable = result.report.window.scroll_height - result.report.window.inner[1];
      expect(reached / scrollable).toBeGreaterThan(0.3);
      expect(reached / scrollable).toBeLessThan(0.6);
    });

    it('types a doubled letter as two presses the page hears, the key up between them (F202)', async () => {
      // Words with doubled letters, and a capital on the key just pressed.
      // A key pressed while it is down sends nothing, and the display
      // dropped such a press: `hello` arrived as `helo` up to 2.0.4.
      const text = 'hello bookkeeper Mississippi aaa Lloyd';
      const run = await withContext('doubled', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 200_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'click', selector: '#field' },
            { action: 'type', selector: '#field', text },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      expect(report.field).toBe(text);
      // Every press is heard, and every one after the key came up.
      const keys = report.events.filter(
        (event) =>
          (event.type === 'keydown' || event.type === 'keyup') &&
          event.key !== 'Shift' &&
          event.key !== undefined,
      );
      expect(keys.filter((event) => event.type === 'keydown')).toHaveLength(text.length);
      const down = new Set<string>();
      for (const event of keys) {
        const code = event.code ?? '';
        if (event.type === 'keydown') {
          expect(down.has(code), `${event.key ?? ''} at ${event.t}`).toBe(false);
          down.add(code);
        } else {
          down.delete(code);
        }
      }
    });

    it('types two characters of one key whole, the key up between them (browser-06)', async () => {
      // On the display's German layout `5` and `%`, `q` and `@` (AltGr),
      // `7` and `/` are one key each: the second came while the first was
      // down, and the display dropped it (`25%` arrived as `25`).
      const pairs = '25% 1! 7/ 5% q@ e€ -_ .: 0= 25% 1! 7/ q@ e€ .: 5% 1! 7/ q@ -_';
      const text = `${pairs} ${pairs}`;
      const run = await withContext('one-key', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 240_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'click', selector: '#field' },
            { action: 'type', selector: '#field', text, timeout_ms: 200_000 },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      expect(report.field).toBe(text);
      // Every press is heard, and every one after its key came up.
      const keys = report.events.filter(
        (event) =>
          (event.type === 'keydown' || event.type === 'keyup') &&
          event.key !== 'Shift' &&
          event.key !== 'AltGraph' &&
          event.key !== undefined,
      );
      expect(keys.filter((event) => event.type === 'keydown')).toHaveLength(text.length);
      const down = new Set<string>();
      for (const event of keys) {
        const code = event.code ?? '';
        if (event.type === 'keydown') {
          expect(down.has(code), `${event.key ?? ''} at ${event.t}`).toBe(false);
          down.add(code);
        } else {
          down.delete(code);
        }
      }
    });

    /**
     * The keys a page heard (modifiers left out) and how long each was
     * held. A key is its `code`; keys lent to characters have none, and
     * are told apart by the character (`key` is the same down and up).
     */
    /**
     * The keys of a report and how long each was held, by the time the
     * browser stamped each event with (`event.timeStamp`, the platform's
     * time of the key), or by when the page's handler ran (`t`): a page
     * whose main thread stalls handles the keys of the stall together.
     */
    const keysAndHolds = (
      report: ReturnType<typeof inputReportOf>,
      clock: 'stamp' | 't' = 'stamp',
    ) => {
      const keys = report.events.filter(
        (event) =>
          (event.type === 'keydown' || event.type === 'keyup') &&
          event.key !== 'Shift' &&
          event.key !== 'AltGraph',
      );
      const holds: [string, string, number][] = [];
      const down = new Map<string, number>();
      for (const event of keys) {
        const code = event.code ?? '';
        const id = code === '' ? `|${event.key ?? ''}` : code;
        const time = clock === 'stamp' ? (event.stamp ?? event.t) : event.t;
        if (event.type === 'keydown') {
          down.set(id, time);
        } else {
          const at = down.get(id);
          if (at !== undefined) {
            holds.push([event.key ?? '', code, Math.round(time - at)]);
            down.delete(id);
          }
        }
      }
      return { keys, holds };
    };
    const median = (values: number[]) =>
      [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)] ?? 0;

    it('types letters its layout lacks with dead keys, every key held as a hand holds it (browser-07)', async () => {
      // The German layout has no key for `é`, `ç`, `ñ`: they were typed on
      // a key lent at the press, which Chrome named "\u0000", held 0 to
      // 29 ms while the keyboard changed. A German typist types `´`, `e`.
      const text = 'Café au lait, Señor García, ça va, crème brûlée';
      const run = await withContext('dead-keys', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 200_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'click', selector: '#field' },
            { action: 'type', selector: '#field', text, timeout_ms: 150_000 },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      const { keys, holds } = keysAndHolds(report);
      measured('the keys of letters made with dead keys', {
        dead: keys
          .filter((event) => event.key === 'Dead' || /[éçñíèûü]/.test(event.key ?? ''))
          .map((event) => [event.type, event.key, event.code]),
        holds: holds.map(([key, code, held]) => `${key}/${code}:${held}`),
        first: report.events
          .filter((event) => event.type.startsWith('key') || event.type.startsWith('composition'))
          .slice(0, 24)
          .map((event) => [event.type, event.key ?? null, event.code ?? null]),
        sequence: report.events
          .filter((event) => /^(key|composition|input|beforeinput)/.test(event.type))
          .map((event) => [
            Math.round(event.t),
            event.type,
            event.key ?? null,
            event.code ?? null,
            event.key_code ?? null,
            event.data ?? null,
            event.input_type ?? null,
            event.composing ?? null,
          ]),
      });
      expect(report.field).toBe(text);
      // Every key a page hears is held as a hand holds it, and named. A
      // letter's own key (lent or dead) is held as long as the others: a
      // press that waited for the keyboard to change was held about half
      // as long (medians 0.46 of the others' in both engines up to 2.0.4).
      expect(holds.filter(([, , held]) => held < 25)).toEqual([]);
      const special = holds.filter(([key, code]) => code === '' || key === 'Dead');
      const ordinary = holds.filter(([key, code]) => code !== '' && key !== 'Dead');
      expect(special.length).toBeGreaterThanOrEqual(7);
      expect(median(special.map(([, , held]) => held))).toBeGreaterThan(
        0.75 * median(ordinary.map(([, , held]) => held)),
      );
      expect(keys.filter((event) => event.key === '\u0000')).toEqual([]);
      // Both engines compose the dead keys: only `ñ`, for which the German
      // layout has no dead key, is lent one (`code` empty). Camoufox
      // composed none up to the review of #115 (its window never had the
      // display's keyboard focus): each such letter was lent a key.
      expect(keys.filter((event) => event.code === '' && event.key !== 'ñ')).toEqual([]);
      // Each composed letter's key presses, composition and input events
      // (key releases are left out) as each browser gives them on this
      // layout (F228). Firefox: measured on stock Firefox 156.0.1 and the
      // bare Camoufox build, nothing driving either, typed into with
      // xdotool, event for event alike. Chrome: Kage's Chrome as it was
      // before F228, not measured on a Chrome nothing drives. The accent
      // shown is GTK's simple input method's: no GTK_IM_MODULE is set in
      // the image; a desktop that sets one (IBus) can give other events.
      // [dead key's code, letter, its code and keyCode, the accent shown
      // while composing, the letter made]
      const composed: Composed[] = [
        ['Equal', 'e', 'KeyE', 69, '´', 'é'],
        ['Equal', 'i', 'KeyI', 73, '´', 'í'],
        ['Equal', 'c', 'KeyC', 67, '¸', 'ç'],
        ['Equal', 'e', 'KeyE', 69, '`', 'è'],
        ['Backquote', 'u', 'KeyU', 85, '^', 'û'],
        ['Equal', 'e', 'KeyE', 69, '´', 'é'],
      ];
      expect(compositionsOf(report)).toEqual(
        composed.map((letter) => compositionEvents(subject.name, letter)),
      );
    });

    it('lends each of twelve characters a spare key of its own, each held as a hand holds it (browser-07)', async () => {
      // Twelve letters no key or dead key of the German layout makes: every
      // spare key the display lends before typing is used, each one a key
      // a page hears with no `code` (others would be F13 to F24, Lang5,
      // IntlRo or IntlYen).
      const text = 'абвгд ежзийкл вдаг';
      const run = await withContext('lent-keys', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 200_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'click', selector: '#field' },
            { action: 'type', selector: '#field', text, timeout_ms: 150_000 },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      const { keys, holds } = keysAndHolds(report);
      measured('the keys lent to twelve letters', {
        holds: holds.map(([key, code, held]) => `${key}/${code}:${held}`),
      });
      expect(report.field).toBe(text);
      const letters = keys.filter((event) => event.key !== ' ');
      expect(letters.filter((event) => event.type === 'keydown')).toHaveLength(16);
      expect(
        letters.filter((event) => event.code !== '' || !/^[а-л]$/.test(event.key ?? '')),
      ).toEqual([]);
      expect(holds.filter(([, , held]) => held < 25)).toEqual([]);
      const lent = holds.filter(([, code]) => code === '').map(([, , held]) => held);
      const spaces = holds.filter(([, code]) => code === 'Space').map(([, , held]) => held);
      expect(lent).toHaveLength(16);
      expect(median(lent)).toBeGreaterThan(0.75 * median(spaces));
    });

    it('measures how long a key is held by the browser’s time of it, which a page’s stall does not bunch (the review of #115)', async () => {
      // A Chrome main thread that stalled 280 ms during `в`'s hold handed
      // the page `г` and `д` with holds of 1 ms by the handler's clock
      // (a flake of browser-07). The browser stamps each event with the
      // platform's time of the key: those holds are the hand's.
      const text = 'abcdefgh';
      const run = await withContext('stall', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/input/?stall=c') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'click', selector: '#field' },
            { action: 'type', selector: '#field', text },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      expect(report.field).toBe(text);
      const byStamp = keysAndHolds(report).holds;
      const byHandler = keysAndHolds(report, 't').holds;
      measured('holds over a stall', {
        stamp: byStamp.map(([key, , held]) => `${key}:${held}`),
        handler: byHandler.map(([key, , held]) => `${key}:${held}`),
      });
      // The stall bunched the handler's clock, not the browser's stamps: it
      // outlasts the press of the key after `c`, whatever the hand's pace.
      expect(byHandler.filter(([, , held]) => held < 25).length).toBeGreaterThan(0);
      expect(byStamp.filter(([, , held]) => held < 25)).toEqual([]);
    });

    it('names a key lent after the display’s first key, as a keyboard names it (QA round four typing-01)', async () => {
      // Chrome reads the display's key map when its first key comes, and
      // again only when the display announces a new keyboard: a key lent
      // later was named "\u0000" (keyCode 0), though the field got its
      // letter. Every flow of a persona but its first typed after a key
      // already: a select's arrows, a word with nothing lent.
      const typing = (text: string) => ({
        behavior: { seed: SEEDS.first, typos: false },
        timeout_ms: 120_000,
        actions: [
          { action: 'goto' as const, url: named('/input/') },
          { action: 'wait_for' as const, selector: 'body[data-ready]' },
          { action: 'click' as const, selector: '#field' },
          { action: 'type' as const, selector: '#field', text },
          { action: 'wait_for' as const, ms: 300 },
          { action: 'extract' as const, capture: DOM },
        ],
      });
      const runs = await withContext('lent-after-first-key', async (context) => [
        await flow(context, typing('abc')),
        await flow(context, typing('ñ жз abc é')),
        await flow(context, typing('ю я ñ è')),
      ]);
      const reports = runs.map((run) => inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null));
      const lent = reports.slice(1).map((report) =>
        keysAndHolds(report)
          .keys.filter((event) => event.code === '')
          .map((event) => `${event.type}:${event.key ?? ''}`),
      );
      measured('the keys lent after the first key of the display', { lent });
      // A later flow composes dead keys as the first does: the browser's
      // window keeps the keyboard focus (Camoufox: the review of #115).
      expect(reports.map((report) => report.field)).toEqual(['abc', 'ñ жз abc é', 'ю я ñ è']);
      expect(reports.map((report) => report.focused)).toEqual([true, true, true]);
      for (const report of reports) {
        expect(keysAndHolds(report).keys.filter((event) => event.key === '\u0000')).toEqual([]);
      }
      // Each lent letter is named as itself, down and up, once each, and
      // nothing else is lent. Letter by letter: a fast hand's keys overlap,
      // and the next letter may go down before the last comes up (F239).
      const letters = [
        ['ñ', 'ж', 'з'],
        ['ю', 'я', 'ñ'],
      ];
      letters.forEach((expected, run) => {
        const heard = lent[run] ?? [];
        for (const letter of expected) {
          expect(heard.filter((entry) => entry === `keydown:${letter}`)).toHaveLength(1);
          expect(heard.filter((entry) => entry === `keyup:${letter}`)).toHaveLength(1);
        }
        expect(heard).toHaveLength(expected.length * 2);
      });
    });

    /** A flow that types a text into the recorder's field and reads what the page heard. */
    const typeIntoField = async (
      profile: string,
      text: string,
      change: Partial<OpenContextRequest> = {},
      document?: FingerprintDocument,
    ) => {
      const run = await withContext(
        profile,
        (context) =>
          flow(context, {
            behavior: { seed: SEEDS.first, typos: false },
            timeout_ms: 120_000,
            actions: [
              { action: 'goto', url: named('/input/') },
              { action: 'wait_for', selector: 'body[data-ready]' },
              { action: 'click', selector: '#field' },
              { action: 'type', selector: '#field', text, timeout_ms: 90_000 },
              { action: 'wait_for', ms: 300 },
              { action: 'extract', capture: DOM },
            ],
          }),
        document === undefined ? { change } : { change, document },
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      return inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
    };

    it('types on the keyboard of the persona’s language and country: Quebec’s Canadian French (QA round four typing-03)', async () => {
      // A `fr-CA` persona typed on France's AZERTY: `a` on `KeyQ`, `é` on
      // `Digit2`. Keyboards sold in Quebec are Canadian French, QWERTY.
      const report = await typeIntoField('fr-ca', 'aqzwm é', {
        locale: 'fr-CA',
        languages: ['fr-CA', 'fr', 'en-CA', 'en'],
        timezone: 'America/Toronto',
      });
      expect(report.field).toBe('aqzwm é');
      const codes = report.events
        .filter((event) => event.type === 'keydown' && event.key !== 'Shift')
        .map((event) => `${event.key ?? ''}:${event.code ?? ''}`);
      measured('fr-CA keys', { codes });
      expect(codes).toEqual([
        'a:KeyA',
        'q:KeyQ',
        'z:KeyZ',
        'w:KeyW',
        'm:KeyM',
        ' :Space',
        'é:Slash',
      ]);
    });

    it('types a line break as one Enter, also where the text has CR LF (typing-02)', async () => {
      // `\r\n` was two Enters: a text area got an empty line the text does not have.
      const report = await typeIntoField('crlf', 'eins\r\nzwei\ndrei');
      const enters = report.events.filter(
        (event) => event.type === 'keydown' && event.key === 'Enter',
      );
      expect(enters).toHaveLength(2);
      expect(report.field).toBe('einszweidrei');
    });

    it('types a lent capital with Shift, as a hand does (F244)', async () => {
      // The German layout has no key for `Ñ`: it was typed on a lent key
      // without Shift. Now its small letter's key is lent, and Shift held
      // for it. `É` is the dead key and Shift with `E` in both engines.
      const text = 'Ñu Élan ñ';
      const report = await typeIntoField('lent-capital', text);
      expect(report.field).toBe(text);
      const capitals = report.events.filter(
        (event) => event.type === 'keydown' && (event.key === 'Ñ' || event.key === 'É'),
      );
      measured('lent capitals', {
        capitals: capitals.map((event) => [event.key, event.code, event.shift]),
      });
      expect(capitals.map((event) => event.key)).toEqual(['Ñ']);
      expect(capitals.every((event) => event.shift === true && event.code === '')).toBe(true);
      // A small letter on the same key is typed without Shift.
      const small = report.events.filter((event) => event.type === 'keydown' && event.key === 'ñ');
      expect(small.map((event) => event.shift)).toEqual([false]);
    });

    it('types `^` and the grave accent with their dead key and a space where the browser composes (F244)', async () => {
      // A German typist types `^` as its dead key and then the space bar;
      // both engines compose it so (Camoufox since the review of #115).
      const text = 'x^2 `ls` 3^4';
      const report = await typeIntoField('spacing-accents', text);
      expect(report.field).toBe(text);
      const keys = report.events.filter((event) => event.type === 'keydown');
      measured('spacing accents', {
        keys: keys.map((event) => [event.key, event.code]),
      });
      expect(keys.filter((event) => event.code === '')).toEqual([]);
      expect(
        keys.filter((event) => event.code === 'Backquote' || event.code === 'Equal'),
      ).toHaveLength(4);
    });

    it('types every letter of French in Quebec on a key or with a dead key (the review of #115)', async () => {
      // On Canadian French `à`, `è`, `ù` come from the dead grave, `ç`
      // from the dead cedilla, `â`, `ê` from the dead circumflex: Camoufox
      // composed none of them, and lent each a key with no `code`, in
      // every sentence. Windows gives Quebec the same keyboard: a persona
      // types on it whatever system it claims.
      const text = 'Ça va à Montréal, très où? Être, ÉTÉ, Noël.';
      const report = await typeIntoField('fr-ca-letters', text, {
        locale: 'fr-CA',
        languages: ['fr-CA', 'fr', 'en-CA', 'en'],
        timezone: 'America/Toronto',
      });
      expect(report.field).toBe(text);
      const keys = report.events.filter((event) => event.type === 'keydown');
      measured('fr-CA letters', {
        keys: keys.map((event) => [event.key, event.code, event.shift]),
      });
      expect(keys.filter((event) => event.code === '')).toEqual([]);
      // Capitals with Shift: `Ç` and `É` too.
      const capitals = keys.filter((event) => /^[A-ZÇÉ]$/.test(event.key ?? ''));
      expect(capitals.every((event) => event.shift === true)).toBe(true);
    });

    it('types Romanian on the persona’s Romanian keyboard, every letter on a key (the review of #115)', async () => {
      // `ă` was not known by its X symbol (`abreve`): typed with a dead
      // breve, or on a lent key.
      const text = 'Știință și țară, Ăla în față.';
      const report = await typeIntoField('ro', text, {
        locale: 'ro-RO',
        languages: ['ro-RO', 'ro', 'en'],
        timezone: 'Europe/Bucharest',
      });
      expect(report.field).toBe(text);
      const keys = report.events.filter((event) => event.type === 'keydown');
      measured('ro letters', { keys: keys.map((event) => [event.key, event.code, event.shift]) });
      expect(keys.filter((event) => event.code === '' || event.key === 'Dead')).toEqual([]);
      // Camoufox claims Windows or macOS, whose Romanian keyboard is the
      // standard one: its letters are plain keys. Chrome claims Linux,
      // whose Romanian keyboard has them with AltGr.
      const altGr = keys.filter((event) => event.key === 'AltGraph');
      if (subject.name === 'firefox') {
        expect(altGr).toEqual([]);
      } else {
        expect(altGr.length).toBeGreaterThan(0);
      }
    });

    it('types a capital its layout lacks, whose small letter has a key, with Shift (the review of #115)', async () => {
      // `Ç` on France's AZERTY: `ç` is a key, `Ç` on none. It was lent a
      // key of its own, typed without Shift; now `ç` keeps its key and `Ç`
      // is typed with Shift on a key lent both.
      const text = 'Ça, ça';
      const report = await typeIntoField('fr-capital', text, {
        locale: 'fr-FR',
        languages: ['fr-FR', 'fr', 'en'],
        timezone: 'Europe/Paris',
      });
      expect(report.field).toBe(text);
      const keys = report.events.filter((event) => event.type === 'keydown');
      measured('fr capital', { keys: keys.map((event) => [event.key, event.code, event.shift]) });
      expect(
        keys.filter((event) => event.key === 'Ç').map((event) => [event.code, event.shift]),
      ).toEqual([['', true]]);
      expect(keys.filter((event) => event.key === 'ç').map((event) => event.code)).toEqual([
        'Digit9',
      ]);
    });

    it('types a tilde with its dead key and the space bar where the layout has only that (the review of #115)', async () => {
      // Portugal's layout has `~` only as a dead key: a typist there types
      // it, then the space bar. Brazil's ABNT2 on a Linux display has `~`
      // with AltGr on the same key too, which is typed so; `ã` is the dead
      // tilde and `a` on both.
      for (const [locale, timezone] of [
        ['pt-PT', 'Europe/Lisbon'],
        ['pt-BR', 'America/Sao_Paulo'],
      ] as const) {
        const text = 'a~b ~ ão';
        const report = await typeIntoField(`tilde-${locale}`, text, {
          locale,
          languages: [locale, 'pt', 'en'],
          timezone,
        });
        expect(report.field).toBe(text);
        const keys = report.events.filter((event) => event.type === 'keydown');
        measured(`tilde ${locale}`, { keys: keys.map((event) => [event.key, event.code]) });
        expect(keys.filter((event) => event.code === '')).toEqual([]);
        const dead = keys.filter((event) => event.key === 'Dead' || event.key === 'Process');
        // Chrome names both keys of a composition `Process`, Firefox the
        // dead key `Dead` and the next key as itself.
        const each = subject.name === 'firefox' ? 1 : 2;
        expect(dead).toHaveLength(each * (locale === 'pt-PT' ? 3 : 1));
      }
    });

    it('types more letters its layout lacks than it has spare keys, each named and held as a hand holds it (F229)', async () => {
      // Twenty-five letters no key or dead key of the German layout makes,
      // twelve spare keys: up to F229 the rest were lent the one key at
      // the press, which took the keyboard's change out of their holds
      // and, before #105, was named "\u0000" in Chrome. Now the twelve are
      // lent again as the text goes, each before it is needed.
      const text = 'абвгд ежзийкл мнопр стуфх цчш абв мнс тух ца';
      const report = await typeIntoField('lent-past-spares', text);
      const { keys, holds } = keysAndHolds(report);
      const presses = keys.filter((event) => event.type === 'keydown');
      const intervals = presses
        .slice(1)
        .map((event, index) =>
          Math.round((event.stamp ?? event.t) - (presses[index]?.stamp ?? presses[index]?.t ?? 0)),
        );
      measured('letters past the spare keys', {
        holds: holds.map(([key, code, held]) => `${key}/${code}:${held}`),
        intervals,
        names: presses.map((event) => `${event.key ?? ''}/${event.code ?? ''}`),
      });
      expect(report.field).toBe(text);
      expect(presses.filter((event) => event.key === '\u0000')).toEqual([]);
      const letters = presses.filter((event) => event.key !== ' ');
      expect(
        letters.filter((event) => event.code !== '' || !/^[а-ш]$/.test(event.key ?? '')),
      ).toEqual([]);
      // The plan holds a key 35 ms at the least, and keeps 60 to 220 ms
      // between presses (the slack of a busy machine as elsewhere). Up to
      // F229, since #105, the letters past the spare keys were held 0 to 1
      // ms and came 0 to 13 ms after the key before them, in both engines.
      expect(holds.filter(([, , held]) => held < 30)).toEqual([]);
      const [low, high] = HUMAN_BOUNDS.keyIntervalMs;
      expect(intervals.filter((interval) => interval < low - 25 || interval > high + 90)).toEqual(
        [],
      );
      const lent = holds.filter(([, code]) => code === '').map(([, , held]) => held);
      const spaces = holds.filter(([, code]) => code === 'Space').map(([, , held]) => held);
      expect(median(lent)).toBeGreaterThan(0.75 * median(spaces));
    });

    it('composes letters with dead keys while the keys lent for a text are lent again (F229)', async () => {
      // Sixteen letters the German layout lacks, each followed by one its
      // dead keys make: a key is lent again just after a lent letter came
      // up, while the dead key after it is composing.
      const pairs: [string, Composed][] = [
        ['а', ['Equal', 'e', 'KeyE', 69, '´', 'é']],
        ['б', ['Equal', 'i', 'KeyI', 73, '´', 'í']],
        ['в', ['Equal', 'e', 'KeyE', 69, '`', 'è']],
        ['г', ['Backquote', 'u', 'KeyU', 85, '^', 'û']],
      ];
      const letters = Array.from('абвгдежзийклмноп');
      const sequence = letters.map((letter, index) => {
        const pair = pairs[index % pairs.length] ?? never();
        return [letter, pair[1]] as const;
      });
      const text = sequence.map(([letter, composed]) => `${letter}${composed[5]}`).join(' ');
      const report = await typeIntoField('relent-composing', text);
      measured('composing while keys are lent again', {
        compositions: compositionsOf(report).map((events) => events.join(' | ')),
      });
      expect(report.field).toBe(text);
      expect(compositionsOf(report)).toEqual(
        sequence.map(([, composed]) => compositionEvents(subject.name, composed)),
      );
      const presses = report.events.filter((event) => event.type === 'keydown');
      expect(presses.filter((event) => event.key === '\u0000')).toEqual([]);
    });

    it('types capitals its layout lacks, more than it has spare keys, with Shift held while keys are lent again (the review of F229)', async () => {
      // Capitals are typed with Shift on their small letter's key (F244);
      // a key lent again while Shift is down announces a new keyboard
      // under the held modifier.
      const text = 'АБВГД ЕЖЗИЙ КЛМНО ПРСТУ ФХЦЧШ';
      const report = await typeIntoField('lent-capitals', text);
      const { holds } = keysAndHolds(report);
      const presses = report.events.filter((event) => event.type === 'keydown');
      const letters = presses.filter((event) => /^[А-Ш]$/.test(event.key ?? ''));
      measured('capitals past the spare keys', {
        letters: letters.map(
          (event) => `${event.key ?? ''}/${event.code ?? ''}/${String(event.shift)}`,
        ),
        holds: holds.map(([key, code, held]) => `${key}/${code}:${held}`),
      });
      expect(report.field).toBe(text);
      expect(letters).toHaveLength(25);
      expect(letters.filter((event) => event.code !== '' || event.shift !== true)).toEqual([]);
      expect(presses.filter((event) => event.key === '\u0000')).toEqual([]);
      expect(holds.filter(([, , held]) => held < 30)).toEqual([]);
    });

    it('presses Shift again only a moment after it came up (F270)', async () => {
      // `A`, `b`, `C`: Shift came up for `b` and went down again for `C`
      // within a few milliseconds of its release, which no finger does. A
      // fast typist's persona (key interval median 106 ms), whose plans
      // did so about once in a text of 72 keys up to F270: Chrome's page
      // heard Shift again 7 to 10 ms after its release; Firefox's, typed
      // by the same persona, no sooner than 14 ms. So this case fails
      // without the fix in Chrome only; the unit tests cover the plan.
      const fast = await generate(
        '62dcafe44b23c056fbed9af8530148e49ea8c58ff9c3d14c2552ed4029e8ca6c',
      );
      const text = 'AbCdEfGhIjKlMnOpQrStUvWx'.repeat(9);
      const report = await typeIntoField('shift-again', text, {}, fast);
      expect(report.field).toBe(text);
      const shifts = report.events.filter(
        (event) => (event.type === 'keydown' || event.type === 'keyup') && event.key === 'Shift',
      );
      const gaps: number[] = [];
      let up: number | null = null;
      for (const event of shifts) {
        const at = event.stamp ?? event.t;
        if (event.type === 'keyup') {
          up = at;
        } else if (up !== null) {
          gaps.push(Math.round((at - up) * 10) / 10);
        }
      }
      measured('Shift pressed again', { gaps });
      expect(gaps.length).toBeGreaterThanOrEqual(100);
      // The browser's stamps of two keys can be a millisecond or two
      // closer than the display had them.
      expect(gaps.filter((gap) => gap < REPRESS_MS[0] - 3)).toEqual([]);
    });

    it('types a capital past the spare keys with Shift on its small letter’s key (F244)', async () => {
      // Twelve letters take the twelve spare keys of the German layout;
      // `Ж`'s small letter is not among them: a key is lent it again while
      // the text is typed (the key at the press up to F229), with `ж` and
      // `Ж` on it, and it is typed with Shift.
      const text = 'абвгдеёзийкл Ж';
      const report = await typeIntoField('spare-capital', text);
      expect(report.field).toBe(text);
      const capital = report.events.filter(
        (event) => event.type === 'keydown' && event.key === 'Ж',
      );
      measured('spare capital', { capital: capital.map((event) => [event.code, event.shift]) });
      expect(capital.map((event) => [event.code, event.shift])).toEqual([['', true]]);
    });

    it('types where the hand clicks after the page opened a window of its own (the review of #115)', async () => {
      // A window that opens takes the focus; the flow puts its page in
      // front again (`keepFront`), and the hand clicks the field. The keys
      // must reach that page, and compose there.
      const text = 'été où';
      const run = await withContext('window', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 90_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'click', selector: '#window' },
            { action: 'wait_for', ms: 1500 },
            { action: 'click', selector: '#field' },
            { action: 'type', selector: '#field', text },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      const keys = report.events.filter((event) => event.type === 'keydown');
      measured('typing after a window opened', {
        field: report.field,
        focused: report.focused,
        opened: report.opened,
        keys: keys.map((event) => [event.key, event.code]),
      });
      expect(report.opened).toBe(true);
      expect(report.field).toBe(text);
      expect(keys.filter((event) => event.code === '')).toEqual([]);
      expect(report.focused).toBe(true);
      const focusOf = report.events
        .filter((event) => event.type === 'blur' || event.type === 'focus')
        .map((event) => `${event.type}:${event.target ?? 'window'}`);
      measured('focus after a window opened', { focusOf });
      // The page lost the focus to the window it opened, and had it again:
      // Firefox's focus is its own (with `focusmanager.testmode` on, or
      // locked on by the build, a page never loses it).
      const blurred = focusOf.indexOf('blur:window');
      expect(blurred).toBeGreaterThanOrEqual(0);
      expect(focusOf.slice(blurred + 1).some((entry) => entry.startsWith('focus:'))).toBe(true);
    });

    it('types composed letters after a window a page opened was closed outside a flow (the review of #115)', async () => {
      // Outside a flow a tab or window a page opened is closed, and every
      // request but the first gets a fresh tab: the browser's window must
      // have the keyboard focus again, as a window manager gives it.
      const text = 'été où';
      const runs = await withContext('window-closed', async (context) => [
        await flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'click', selector: '#window' },
            { action: 'wait_for', ms: 1500 },
            { action: 'extract', capture: DOM },
          ],
        }),
        await flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'wait_for', ms: 600 },
            { action: 'click', selector: '#field' },
            { action: 'type', selector: '#field', text },
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: DOM },
          ],
        }),
      ]);
      expect(runs.every((run) => run.steps.every((step) => step.ok))).toBe(true);
      const [opener, typed] = runs.map((run) =>
        inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null),
      );
      expect(opener?.opened).toBe(true);
      const keys = (typed?.events ?? []).filter((event) => event.type === 'keydown');
      measured('typing after a window was closed', {
        field: typed?.field,
        focused: typed?.focused,
        keys: keys.map((event) => [event.key, event.code]),
      });
      expect(typed?.field).toBe(text);
      expect(keys.filter((event) => event.code === '')).toEqual([]);
      expect(typed?.focused).toBe(true);
    });

    it('gives the window the keyboard focus a desktop gives it: a page with no input has it (the review of #115)', async () => {
      // Camoufox runs with the focus its own (`focusmanager.testmode` off):
      // the engine gives its window the display's focus at launch.
      const run = await withContext('focus', (context) =>
        flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'wait_for', ms: 600 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      expect(report.focused).toBe(true);
    });

    it('stops a type step whose budget ran out: the next flow on the context hears none of its keys', async () => {
      // A type step longer than its budget typed on after the flow had
      // returned, into the page of whatever came next on the context.
      const text = 'the quick brown fox jumps over the lazy dog '.repeat(3);
      const { first, second } = await withContext('stopped-type', async (context) => {
        const timedOut = await flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'type', selector: '#field', text, timeout_ms: 2000 },
          ],
        });
        const next = await flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/input/?next') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'wait_for', ms: 4000 },
            { action: 'extract', capture: DOM },
          ],
        });
        return { first: timedOut, second: next };
      });
      expect(first.steps.map((step) => [step.action, step.ok])).toEqual([
        ['goto', true],
        ['wait_for', true],
        ['type', false],
      ]);
      expect(first.steps.at(-1)?.error).toMatch(/^type did not finish within \d+ ms$/);
      expect(second.steps.every((step) => step.ok)).toBe(true);
      const report = inputReportOf(second.steps.at(-1)?.capture?.dom_html ?? null);
      measured('what the next flow heard after a type step ran out of budget', {
        keys: report.events.filter((event) => event.type.startsWith('key')).length,
      });
      expect(report.events.filter((event) => event.type.startsWith('key'))).toEqual([]);
      expect(report.field).toBe('');
    });

    it('types no more of a text where a Tab leaves the page, and goes back where the browser lets it', async () => {
      // `#choice`, after `#field`, is the last thing on the page that takes the focus.
      const last: readonly FlowAction[] = [
        { action: 'type', selector: '#field', text: 'a\t\tfix\n' },
        { action: 'type', selector: '#field', text: 'a\t\t\t\tfix\n' },
        { action: 'type', selector: '#field', text: 'a\t\t\t\t\t\tfix\n' },
        { action: 'type', selector: '#field', text: 'a\t\t' },
      ];
      await withContext('tab-left', async (context) => {
        const begins: readonly FlowAction[] = [
          { action: 'goto', url: named('/input/') },
          { action: 'wait_for', selector: 'body[data-ready]' },
        ];
        const heard = async (actions: readonly FlowAction[]) => {
          const { steps, final } = await flow(context, {
            behavior: { seed: SEEDS.first, typos: false },
            capture: DOM,
            timeout_ms: 90_000,
            actions: [...begins, ...actions],
          });
          const report = inputReportOf(final.result.dom_html ?? null);
          const keys = (type: string) =>
            report.events.filter((event) => event.type === type).map((event) => event.key);
          measured('what a page heard of a Tab that left it', {
            actions: JSON.stringify(actions),
            events: report.events
              .filter((event) => /^(key|focus|blur)/.test(event.type))
              .map((event) => [event.type, event.key ?? event.target, Math.round(event.t)]),
          });
          return {
            error: steps.at(-1)?.error,
            address: final.result.final_url,
            focused: report.focused,
            field: report.field,
            downs: keys('keydown'),
          };
        };
        for (const step of last) {
          // The page heard no key but those up to the one that left it.
          expect(await heard([step]), JSON.stringify(step)).toEqual({
            error: '`Tab` left the page',
            address: named('/input/'),
            focused: subject.tabReturns,
            field: 'a',
            downs: ['a', 'Tab', 'Tab'],
          });
        }
        for (const human of [true, false]) {
          const pressed = await heard([
            { action: 'click', selector: '#field' },
            { action: 'press', key: 'Tab', human },
            { action: 'press', key: 'Tab', human },
          ]);
          expect(pressed, String(human)).toMatchObject({
            error: '`Tab` left the page',
            focused: subject.tabReturns,
            downs: ['Tab', 'Tab'],
          });
        }
        // Before the first field, which only the driver can do.
        const before = await heard([
          { action: 'click', selector: '#target' },
          { action: 'press', key: 'Shift+Tab', human: false },
        ]);
        expect(before).toMatchObject({
          error: '`Tab` left the page',
          focused: subject.tabReturns,
        });
        // The context serves on, and a Tab inside the page is one as before.
        const within = await heard([{ action: 'type', selector: '#field', text: 'a\t' }]);
        expect(within).toMatchObject({ error: null, focused: true, downs: ['a', 'Tab'] });
      });
    }, 300_000);

    it('clicks, types and selects through the mouse and keyboard of its display', async () => {
      const text = 'Zürich y@web';
      const run = await withContext('flow-human', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 200_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'hover', selector: '#far' },
            { action: 'click', selector: '#target' },
            { action: 'type', selector: '#field', text },
            { action: 'select', selector: '#choice', value: 'three' },
            { action: 'click', selector: '#bottom' },
            { action: 'wait_for', ms: 400 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.map((step) => [step.action, step.ok, step.error])).toEqual(
        [
          'goto',
          'wait_for',
          'hover',
          'click',
          'type',
          'select',
          'click',
          'wait_for',
          'extract',
        ].map((action) => [action, true, null]),
      );
      expect(run.final).toMatchObject({ ok: true });
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      const statistics = inputStatistics(report);
      // Everything a page can check about where input comes from.
      expect(statistics.untrusted).toBe(0);
      expect(statistics.pointerTypes).toEqual(['mouse']);
      expect(report.field).toBe(text);
      expect(report.choice).toBe('three');
      measured('the buttons of the clicks', {
        presses: report.events
          .filter((event) => event.type === 'mousedown' || event.type === 'mouseup')
          .map((event) => [event.type, event.target, event.t, event.stamp ?? null]),
      });
      measured('the moves of the hand', {
        sent: [run.final.behavior?.moves, run.final.behavior?.positions],
        heard: statistics.moves.map((move) => [move.count, move.duration, move.intervalSpread]),
      });
      measured('a select by the hand and the keyboard', {
        events: report.events
          .filter((event) => event.target === 'choice' && event.type !== 'mousemove')
          .map((event) => [event.type, Math.round(event.t)]),
      });
      const targets = (type: string) =>
        report.events.filter((event) => event.type === type).map((event) => event.target);
      // The hand pressed on each of the four. A `<select>` opens its list
      // on the press, and the list may take the release, as it would a
      // person's: on GitHub's runners Firefox's page saw no click on it in
      // three runs of five. What the page saw on it is written down above.
      expect(targets('mousedown')).toEqual(
        expect.arrayContaining(['target', 'field', 'choice', 'bottom']),
      );
      expect(targets('click')).toEqual(expect.arrayContaining(['target', 'field', 'bottom']));
      // The keyboard is a German one: Z and Y change places, and capitals
      // and @ need their modifier keys.
      const keys = report.events
        .filter((event) => event.type === 'keydown')
        .map((event) => `${event.key ?? ''}/${event.code ?? ''}`);
      expect(keys).toEqual(
        expect.arrayContaining(['Shift/ShiftLeft', 'Z/KeyY', 'y/KeyZ', '@/KeyQ']),
      );
      expect(keys.indexOf('Shift/ShiftLeft')).toBeLessThan(keys.indexOf('Z/KeyY'));
      expect(keys.some((key) => key.startsWith('AltGraph/'))).toBe(true);
      // Movements are curves at a mouse's pace, never lines at a script's.
      expect(statistics.moves.length).toBeGreaterThanOrEqual(3);
      for (const move of statistics.moves) {
        expect(move.straightness).toBeGreaterThan(1);
        expect(move.duration).toBeGreaterThan(120);
        expect(move.duration).toBeLessThan(3200);
        // One interval has nothing to differ from: a page that drew late
        // hears a move as two or three events, some at one time (F274).
        if (move.intervalSpread !== null) {
          expect(move.intervalSpread).toBeGreaterThan(1);
        }
      }
      // Of the moves the hand made, not of those the page heard well: one
      // that reached it as a jump is no path and is missing above (F284).
      const moved = run.final.behavior?.moves ?? 0;
      expect(moved).toBeGreaterThanOrEqual(4);
      const judged = statistics.moves.filter((move) => move.intervalSpread !== null);
      expect(judged.length).toBeGreaterThan(moved / 2);
      // Typing and clicking keep a person's times: the spec's 60 to 220 ms
      // between keys (with the slack of a busy machine), a rest before each
      // click, a button that stays down for a moment.
      expect(statistics.keyIntervals.length).toBeGreaterThanOrEqual(text.length - 2);
      const [low, high] = HUMAN_BOUNDS.keyIntervalMs;
      for (const interval of statistics.keyIntervals) {
        expect(interval).toBeGreaterThan(low - 25);
        expect(interval).toBeLessThan(high + 90);
      }
      for (const hold of statistics.buttonHolds) {
        expect(hold).toBeGreaterThan(30);
        expect(hold).toBeLessThan(260);
      }
      for (const hover of statistics.hovers) {
        expect(hover).toBeGreaterThan(40);
      }
      expect(run.final.behavior).toMatchObject({
        seed: SEEDS.first,
        profile_id: motorProfile(persona.seed).id,
        typos: 0,
        // A flow has no patience and no scrolling of a navigation to report.
        patience_ms: null,
        scroll_reached: null,
        scroll_ended_by: null,
      });
      expect(run.final.behavior?.clicks).toBeGreaterThanOrEqual(4);
    });

    it('presses on an element one pixel high or wide, not beside it (F426)', async () => {
      const thin = Array.from({ length: 10 }, (_, index) => `t${String(index)}`);
      const run = await withContext('thin', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 110_000,
          actions: [
            { action: 'goto', url: named('/input/thin') },
            ...thin.map((id) => ({ action: 'click' as const, selector: `#${id}` })),
            { action: 'wait_for', ms: 300 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.every((step) => step.ok)).toBe(true);
      const page = run.steps.at(-1)?.capture?.dom_html ?? '';
      const pressed = /<pre id="pressed">([^<]*)</.exec(page)?.[1]?.trim().split(' ');
      expect(pressed).toEqual(thin);
    });

    describe('types where a person sees a caret (F529, F532, F544)', () => {
      /** Does the steps on a page of fields: what the steps said, and what is in its fields then. */
      const fill = (
        name: string,
        steps: FlowRequest['actions'],
        behavior: FlowRequest['behavior'] = { seed: SEEDS.first, typos: false },
        document = persona,
      ) =>
        withContext(
          `field-${name}${document === persona ? '' : '-other'}`,
          async (context) => {
            const run = await flow(context, {
              behavior,
              capture: DOM,
              timeout_ms: 200_000,
              actions: [{ action: 'goto', url: named(`/input/fields?name=${name}`) }, ...steps],
            });
            // The page as it stood at the end, also where a step failed.
            const html = run.final.result.dom_html ?? '';
            const did = {
              errors: run.steps.slice(1, steps.length + 1).map((step) => step.error),
              has: /<pre id="has">([^<]*)<\/pre>/.exec(html)?.[1] ?? null,
              html,
            };
            measured('a text into a field', { name, errors: did.errors, has: did.has });
            return did;
          },
          { document },
        );
      const type = (text: string, timeout_ms = 60_000) =>
        ({ action: 'type', selector: '#f', text, timeout_ms }) as const;

      it('types into the line of an editor that has the keys already, and not for a tag in it (F672)', async () => {
        const keys = { action: 'click', selector: '#own' } as const;
        for (const [name, steps, error, has] of [
          ['line', [type('new')], null, 'new|'],
          ['line', [keys, type('new')], null, 'new|'],
          [
            'tag',
            [keys, type('new', 4000)],
            '#f takes no text: <div#own> has the keys',
            'old text Tag|Tag|',
          ],
        ] as const) {
          const did = await fill(name, [...steps]);
          expect([name, did.errors.at(-1), did.has]).toEqual([name, error, has]);
        }
      }, 180_000);

      it('says so where a field takes no text, and types into none beside it', async () => {
        for (const [name, error, has] of [
          ['locked', '#f takes no text: <input#f> has the keys', 'kept|'],
          ['words', '#f takes no text', ''],
          ['keeps', '#f takes no text: <input#own> has the keys', '|'],
        ] as const) {
          const did = await fill(name, [type('hello', 4000)]);
          expect([name, did.errors]).toEqual([name, [error]]);
          expect([name, did.has]).toEqual([name, has]);
        }
      }, 120_000);

      it('types into a field that opens for the click, that is in what was named, or that the click brought', async () => {
        for (const [name, has] of [
          ['opens', 'hello|'],
          ['within', 'hello|'],
          ['brings', 'hello|'],
          ['returns', 'hello|'],
        ] as const) {
          const did = await fill(name, [type('hello')]);
          expect([name, did.errors, did.has]).toEqual([name, [null], has]);
        }
      }, 180_000);

      it('puts a text in the place of the one a field holds, and selects nothing in an empty one', async () => {
        const all = ['Control', 'a'];
        const letters = Array.from('new');
        for (const [name, text, has, downs] of [
          ['filled', 'new', 'new|', [...all, ...letters]],
          ['mail', 'new', 'new|', [...all, ...letters]],
          ['lines', 'new', 'new|', [...all, ...letters]],
          ['editor', 'new', 'new|', [...all, ...letters]],
          ['filled', '', '|', [...all, 'Backspace']],
          ['plain', 'new', 'new|', letters],
          ['emptyarea', 'new', 'new|', letters],
          ['plain', '', '|', []],
        ] as const) {
          const did = await fill(name, [type(text)]);
          const heard = /<pre id="downs">([^<]*)</.exec(did.html)?.[1]?.trim() ?? null;
          expect([name, text, did.errors, did.has, heard]).toEqual([
            name,
            text,
            [null],
            has,
            downs.join(' '),
          ]);
        }
        // The driver's way ends the same.
        for (const name of ['filled', 'lines', 'plain'] as const) {
          const did = await fill(name, [{ ...type('new'), human: false }]);
          expect([name, did.errors, did.has]).toEqual([name, [null], 'new|']);
        }
      }, 400_000);

      it.runIf(subject.name === 'firefox')(
        'selects all with Command where the persona has a Mac',
        async () => {
          const generated = await engine.generatePersona({
            seed: SEEDS.other,
            claimed_os: 'macos',
            languages: LANGUAGES,
            generator: GENERATOR[subject.name],
            screen: SCREEN,
          });
          const document = generated.fingerprint as FingerprintDocument;
          for (const name of ['filled', 'mail', 'lines', 'editor', 'keepsall'] as const) {
            // Its keyboard is a German one: the `@` needs a modifier of its own.
            const did = await fill(name, [type('n@\u00fc')], undefined, document);
            const heard = (id: string) =>
              new RegExp(`<pre id="${id}">([^<]*)<`).exec(did.html)?.[1]?.trim();
            const kept = name === 'keepsall';
            measured('a text a Mac persona replaces', { name, held: heard('held') });
            expect([name, did.errors, did.has]).toEqual([
              name,
              [kept ? 'the page does not let the text that is in #f already be selected' : null],
              kept ? 'old text|' : 'n@\u00fc|',
            ]);
            // Each key, its `code`, and whether Control or Alt was held; Command comes up first.
            expect([name, heard('held')]).toEqual([
              name,
              'Meta MetaLeft false false;a KeyA false false;up Meta;up a;',
            ]);
            expect(heard('downs')?.split(' ')).not.toContain('Control');
          }
        },
        240_000,
      );

      it.runIf(subject.name === 'firefox')(
        'has the driver hold Command for `ControlOrMeta` where the persona has a Mac',
        async () => {
          const generated = await engine.generatePersona({
            seed: SEEDS.other,
            claimed_os: 'macos',
            languages: LANGUAGES,
            generator: GENERATOR[subject.name],
            screen: SCREEN,
          });
          const did = await fill(
            'filled',
            [
              { action: 'click', selector: '#f' },
              { action: 'press', key: 'ControlOrMeta+a', human: false },
            ],
            undefined,
            generated.fingerprint as FingerprintDocument,
          );
          const heard = (id: string) =>
            new RegExp(`<pre id="${id}">([^<]*)<`).exec(did.html)?.[1]?.trim();
          measured('the driver\u2019s key of the system', { held: heard('held') });
          expect(did.errors).toEqual([null, null]);
          expect(heard('downs')).toBe('Meta a');
          expect(heard('held')).toMatch(/;a KeyA false false;/);
        },
        120_000,
      );

      it.runIf(subject.name === 'firefox')(
        'goes back with Command and the bracket where the persona has a Mac and the layout has it (F576)',
        async () => {
          const generated = await engine.generatePersona({
            seed: SEEDS.other,
            claimed_os: 'macos',
            languages: ['en-US', 'en'],
            generator: GENERATOR[subject.name],
            screen: SCREEN,
          });
          await withContext(
            'back-by-command',
            async (context) => {
              const first = named('/input/fields?name=filled');
              const run = await flow(context, {
                timeout_ms: 60_000,
                actions: [
                  { action: 'goto', url: first },
                  { action: 'goto', url: named('/input/fields?name=mail') },
                  { action: 'click', selector: '#f' },
                  { action: 'back', timeout_ms: 20_000 },
                ],
              });
              expect(run.steps.map((step) => step.error)).toEqual([null, null, null, null]);
              expect(run.final.result.final_url).toBe(first);
            },
            {
              document: generated.fingerprint as FingerprintDocument,
              change: { locale: 'en-US' },
            },
          );
        },
        120_000,
      );

      it('asks what has the keys as the button goes down, not before the page gave them away', async () => {
        for (let nth = 0; nth < 3; nth += 1) {
          const did = await fill('keepslate', [type('hello', 4000)]);
          expect([did.errors, did.has]).toEqual([
            ['#f takes no text: <input#own> has the keys'],
            '|',
          ]);
        }
      }, 120_000);

      it('types nothing beside a text the page does not let be selected', async () => {
        const did = await fill('keepsall', [type('new')]);
        expect(did.errors).toEqual([
          'the page does not let the text that is in #f already be selected',
        ]);
        expect(did.has).toBe('old text|');
      }, 120_000);

      it('takes no right letter back for a wrong one the field refused', async () => {
        const text = 'abc0def1'.repeat(50);
        // Without a wrong key that the field refused this would say nothing: not every hand makes one.
        let refused = 0;
        for (const seed of [SEEDS.first, SEEDS.other, 'c'.repeat(64), 'd'.repeat(64)]) {
          const did = await fill('hex', [type(text, 180_000)], { seed, typos: true });
          expect(did.errors).toEqual([null]);
          expect(did.has).toBe(`${text}|`);
          refused = Number(/<span id="refused">(\d+)</.exec(did.html)?.[1]);
          if (refused > 0) {
            break;
          }
        }
        expect(refused).toBeGreaterThan(0);
      }, 400_000);

      it('types a date and a time from their first part on', async () => {
        // The same day whichever comes first, day or month.
        for (const [name, text, has] of [
          ['date', '05052027', '2027-05-05'],
          ['time', '0909', '09:09'],
        ] as const) {
          for (const seed of [SEEDS.first, SEEDS.other]) {
            const did = await fill(name, [type(text)], { seed, typos: false });
            if (name === 'time' && did.errors[0] !== null) {
              // A clock of twelve hours wants to know which half of the day.
              expect(did.errors[0]).toContain('does not hold the text');
              expect(did.has).toBe('|');
              const whole = await fill(name, [type('0909a')], { seed, typos: false });
              expect([whole.errors, whole.has]).toEqual([[null], `${has}|`]);
              continue;
            }
            expect([name, did.errors, did.has]).toEqual([name, [null], `${has}|`]);
          }
        }
      }, 240_000);

      it('goes on after a click on a colour', async () => {
        const did = await fill('colour', [
          { action: 'click', selector: '#c' },
          type('hello'),
          { action: 'click', selector: '#c' },
          { action: 'click', selector: '#b' },
        ]);
        expect(did.errors).toEqual([null, null, null, null]);
        expect(did.has).toBe('#000000|hello|');
        expect(did.html).toContain('>pressed<');
      }, 120_000);
    });

    describe('chooses what a list offers (F528)', () => {
      /** Chooses on each page and sends the form where the page did not go on: the step's error, what the server got, what the page noted. */
      const choose = (asked: readonly (readonly [string, string, number?])[]) =>
        withContext(`select-${asked[0]?.[0] ?? ''}`, async (context) => {
          const found: Record<string, unknown> = {};
          for (const [name, value, timeout] of asked) {
            const run = await flow(context, {
              behavior: { seed: SEEDS.first, typos: false },
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: named(`/input/selects?name=${name}`) },
                {
                  action: 'select',
                  selector: '#s',
                  value,
                  ...(timeout === undefined ? {} : { timeout_ms: timeout }),
                },
                { action: 'extract', capture: DOM },
                ...(['back', 'anew', 'leaves'].includes(name)
                  ? [{ action: 'wait_for' as const, ms: 1000 }]
                  : [
                      { action: 'click' as const, selector: '#send' },
                      { action: 'wait_for' as const, selector: '#chosen' },
                    ]),
                { action: 'extract', capture: DOM },
              ],
            });
            const text = (nth: number, id: string) =>
              new RegExp(`<pre id="${id}">([^<]*)</pre>`).exec(
                run.steps[nth]?.capture?.dom_html ?? '',
              )?.[1] ?? null;
            const step = run.steps[1];
            found[name] = step?.ok
              ? (text(run.steps.length - 1, 'chosen') ?? `noted ${text(2, 'had') ?? ''}`)
              : step?.error;
            measured('a choice in a list', {
              name,
              value,
              came: found[name],
              ms: step?.duration_ms,
            });
          }
          return found;
        });

      it('comes to an option far down a long list well within its time (F698)', async () => {
        const asked = [
          ['years', '2027'],
          ['items', 'Item 20'],
          ['lands', 'Österreich'],
          ['same', '238'],
        ] as const;
        const timed = asked.map(([name, value]) => [name, value, 15_000] as const);
        expect(await choose(timed)).toEqual(Object.fromEntries(asked));
      }, 240_000);

      it('counts only what the open list stops at', async () => {
        const asked = [
          ['separator', 'at'],
          ['holder', 'y'],
          ['hidden', 'fr'],
          ['group', 'thu'],
          ['up', 'a'],
          ['later', 'gra'],
        ] as const;
        expect(await choose(asked)).toEqual(Object.fromEntries(asked));
      }, 240_000);

      it('clicks the option in a list that is open on the page', async () => {
        // Firefox draws the scroll bar over the options: a press on it moves the list.
        for (const [name, value] of [
          ['multiple', 'c'],
          ['multiple', 'h'],
          ['sized', 'b'],
          ['sized', 'g'],
        ] as const) {
          expect(await choose([[name, value]])).toEqual({ [name]: value });
        }
      }, 120_000);

      it('says why where the option cannot be chosen, or another one was', async () => {
        expect(
          await choose([
            ['separator', '-'],
            ['hidden', 'be'],
            ['group', 'mon'],
            ['off', 'a', 3000],
            ['grows', 'b'],
          ]),
        ).toEqual({
          separator: 'the option with the value "-" of #s is disabled',
          hidden: 'the option with the value "be" of #s is hidden',
          group: 'the option with the value "mon" of #s is disabled',
          off: '#s is disabled',
          grows: '#s did not take the option with the value "b": it has "a"',
        });
      }, 240_000);

      it('takes a choice the page heard for made, whatever the page does then', async () => {
        expect(
          await choose([
            ['back', 'b'],
            ['anew', 'b'],
            ['leaves', 'b'],
          ]),
        ).toEqual({ back: 'noted b', anew: 'noted b', leaves: 'b' });
      }, 120_000);
    });

    describe('goes to what a person sees of an element (F526, F527)', () => {
      const seen = (name: string) => named(`/input/seen?name=${name}`);
      /** Clicks the element of each page, and says of each what its step said and what the page heard pressed. */
      const clicksOn = async (names: readonly string[], timeout?: number) =>
        withContext(`seen-${names[0] ?? ''}`, async (context) => {
          const found: Record<string, { error: string | null; met: unknown[] }> = {};
          for (const name of names) {
            await site.reset();
            const run = await flow(context, {
              behavior: { seed: SEEDS.first, typos: false },
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: seen(name) },
                {
                  action: 'click',
                  selector: '#t',
                  ...(timeout === undefined ? {} : { timeout_ms: timeout }),
                },
                { action: 'wait_for', ms: 200 },
              ],
            });
            const step = run.steps[1];
            const met = (await site.reports())
              .filter((report) => report['page'] === 'seen')
              .map((report) => report['met']);
            found[name] = { error: step?.error ?? null, met };
            measured('a click on what a person sees', {
              name,
              error: step?.error ?? null,
              met,
              ms: step?.duration_ms,
            });
          }
          return found;
        });
      const all = (names: readonly string[], met: string) =>
        Object.fromEntries(names.map((name) => [name, { error: null, met: [met] }]));

      it('presses what is there to be pressed, whatever is drawn on it, around it or over it', async () => {
        const own = [
          ...['plain', 'label', 'words', 'through', 'open', 'closed'],
          ...['lines', 'tall', 'hover', 'part', 'terms', 'cropped'],
        ];
        // The button and the link that take the press for what is seen in them.
        const stands = ['icon', 'card', 'passcard', 'passbox', 'passfield'];
        expect(await clicksOn([...own, 'passinner', ...stands])).toEqual({
          ...all([...own, 'passinner'], 't'),
          ...all(stands, 'hit'),
        });
      }, 240_000);

      it('brings an element out from under a head, out of a list, and out of a page in a box', async () => {
        const names = ['head', 'list', 'app', 'croplist', 'beyond', 'beyondapp'];
        expect(await clicksOn(names)).toEqual(all(names, 't'));
      }, 180_000);

      it('waits for a veil to go and for a button to come, and follows one that moved', async () => {
        const names = ['moved', 'veil', 'late', 'grey', 'passing'];
        expect(await clicksOn(names)).toEqual(all(names, 't'));
      }, 180_000);

      it('presses nothing where nobody could press the element, and says why', async () => {
        const past =
          '#t takes no press: a press there goes to what lies behind it (pointer-events: none)';
        const why = {
          covered: '#t is covered by <div#other>',
          dialog: '#t is covered by <dialog#other>',
          hidden: '#t is in the page but not shown',
          folded: '#t is in the page but not shown',
          peek: '#t is in the page but not shown',
          left: '#t lies out of sight to the left',
          right: '#t lies out of sight to the right',
          foot: '#t is covered by <div#other>',
          greyed: '#t is disabled',
          offwords: '#t is disabled',
          passed: past,
          passedin: past,
        };
        const found = await clicksOn(Object.keys(why), 6000);
        expect(found).toEqual(
          Object.fromEntries(
            Object.entries(why).map(([name, error]) => [name, { error, met: [] }]),
          ),
        );
      }, 240_000);

      it('presses an element again that slid away under the button, and no other twice (F700, F736)', async () => {
        const found: Record<string, unknown> = {};
        await withContext('seen-sliding', async (context) => {
          for (const name of [
            'slips',
            'runs',
            'lingers',
            'asks',
            'leaves',
            'goes',
            'jumps',
            'closes',
            'drops',
          ]) {
            await site.reset();
            const run = await flow(context, {
              behavior: { seed: SEEDS.first, typos: false },
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: seen(name) },
                { action: 'click', selector: '#t', timeout_ms: 8000 },
                { action: 'wait_for', ms: 200 },
              ],
            });
            const presses = (await site.reports()).filter((report) => report['page'] === 'seen');
            const clicks = (await askedFor('/chosen')).length;
            found[name] = [run.steps[1]?.error ?? null, Math.min(2, presses.length), clicks];
          }
        });
        measured('a press on what slides away', found);
        expect(found).toEqual({
          slips: [null, 2, 1],
          runs: ['#t did not stay where it was', 2, 0],
          lingers: [null, 2, 1],
          asks: [null, 2, 1],
          // Nor is a page that went on by itself pressed.
          leaves: [null, 1, 0],
          goes: ['no element matches #t', 1, 0],
          // What the page makes of the press itself is no reason to press again.
          jumps: [null, 1, 1],
          closes: [null, 1, 0],
          drops: [null, 1, 0],
        });
      }, 240_000);

      it('goes through a menu that is open for as long as the pointer is on it (F699)', async () => {
        const came: (string | null)[] = [];
        await withContext('menu', async (context) => {
          for (const seed of [SEEDS.first, SEEDS.other]) {
            const run = await flow(context, {
              behavior: { seed, typos: false },
              timeout_ms: 90_000,
              actions: [
                { action: 'goto', url: named('/input/menu') },
                { action: 'hover', selector: '#a', timeout_ms: 8000 },
                { action: 'hover', selector: '#b', timeout_ms: 8000 },
                { action: 'click', selector: '#l', timeout_ms: 8000 },
                { action: 'wait_for', selector: '#chosen' },
              ],
            });
            came.push(run.steps.at(-1)?.error ?? null);
          }
        });
        measured('a menu that opens under the pointer', { came });
        expect(came).toEqual([null, null]);
      }, 240_000);

      it('comes to a row further down in a menu that opened beside the pointer (F699)', async () => {
        const came: Record<string, unknown> = {};
        await withContext('menu-lower', async (context) => {
          for (const path of ['/input/menu', '/input/menu/apart', '/input/menu/none']) {
            const run = await flow(context, {
              behavior: { seed: SEEDS.first, typos: false },
              timeout_ms: 90_000,
              actions: [
                { action: 'goto', url: named(path) },
                { action: 'hover', selector: '#a', timeout_ms: 8000 },
                { action: 'click', selector: '#r', timeout_ms: 8000 },
                { action: 'wait_for', selector: '#chosen' },
              ],
            });
            came[path] = [run.steps.at(-1)?.error ?? null, run.final.behavior?.moves];
          }
        });
        measured('a row further down in a menu', came);
        // Along the row and down in the menu; and straight there where no menu opened.
        expect(came).toEqual({
          '/input/menu': [null, 3],
          '/input/menu/apart': [null, 3],
          '/input/menu/none': [null, 2],
        });
      }, 240_000);

      it('points at a picture its own card draws over, and at none that something else lies over (F669)', async () => {
        const found: Record<string, (string | null)[]> = {};
        const ours = ['tint', 'drawn', 'raised', 'slides'];
        const why = {
          behind: '#t is covered by <div#other>',
          menu: '#t is covered by <div#other>',
          loading: '#t is covered by <div#other>',
          stuck: '#t is covered by <div#other>',
          unseen: '#t is in the page but not shown',
        };
        await withContext('seen-pictures', async (context) => {
          for (const name of [...ours, ...Object.keys(why)]) {
            const run = await flow(context, {
              behavior: { seed: SEEDS.first, typos: false },
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: seen(name) },
                { action: 'hover', selector: '#t', timeout_ms: 8000 },
                // Its card knows of the pointer.
                ...(ours.includes(name)
                  ? [{ action: 'assert', selector: '.card:hover' } as const]
                  : []),
              ],
            });
            found[name] = run.steps.slice(1).map((step) => step.error);
          }
        });
        measured('a picture to point at', found);
        expect(found).toEqual({
          ...Object.fromEntries(ours.map((name) => [name, [null, null]])),
          ...Object.fromEntries(Object.entries(why).map(([name, error]) => [name, [error]])),
        });
        // A press there would be for what lies over it.
        expect(await clicksOn(['tint'], 6000)).toEqual({
          tint: { error: '#t is covered by <div>', met: [] },
        });
      }, 240_000);

      it('presses the frame of another site, and types into a field its label lies over', async () => {
        await site.reset();
        const run = await withContext('seen-frame', (context) =>
          flow(context, {
            behavior: { seed: SEEDS.first, typos: false },
            timeout_ms: 60_000,
            actions: [
              { action: 'goto', url: named('/framed-by-another') },
              { action: 'click', selector: '#frame' },
              { action: 'goto', url: seen('label') },
              { action: 'type', selector: '#t', text: 'lamp' },
              { action: 'assert', selector: '#t:focus' },
              { action: 'goto', url: seen('passfield') },
              { action: 'type', selector: '#t', text: 'lamp' },
              { action: 'assert', selector: '#t:focus' },
            ],
          }),
        );
        expect(run.steps.map((step) => step.error)).toEqual(run.steps.map(() => null));
        expect(run.steps).toHaveLength(8);
        const pressed = (await site.reports()).filter((report) => report['page'] === 'seen');
        expect(pressed.map((report) => [report['name'], report['met']])).toEqual([
          ['plain', 'page'],
          ['label', 't'],
          ['passfield', 'hit'],
        ]);
      }, 120_000);

      it('turns a part of the page past a list in it that takes the wheel', async () => {
        const names = ['inlist', 'fulllist'];
        expect(await clicksOn(names)).toEqual(all(names, 't'));
      }, 180_000);

      it('presses again where the page says only late that the element slid away (F739)', async () => {
        const found: Record<string, unknown> = {};
        for (const name of ['asksslow', 'stalls']) {
          await site.reset();
          const run = await withContext(`seen-${name}`, (context) =>
            flow(context, {
              behavior: { seed: SEEDS.first, typos: false },
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: seen(name) },
                { action: 'click', selector: '#t', timeout_ms: 15_000 },
                { action: 'wait_for', ms: 200 },
              ],
            }),
          );
          found[name] = [run.steps[1]?.error ?? null, (await askedFor('/chosen')).length];
        }
        measured('a press the page tells of late', found);
        expect(found).toEqual({ asksslow: [null, 1], stalls: [null, 1] });
      }, 120_000);

      it('ends on the page a link leads to though the page was busy as it was clicked (F741)', async () => {
        const run = await withContext('seen-slowlink', (context) =>
          flow(context, {
            behavior: { seed: SEEDS.first, typos: false },
            timeout_ms: 60_000,
            actions: [
              { action: 'goto', url: seen('slowlink') },
              { action: 'click', selector: '#t', timeout_ms: 15_000 },
            ],
          }),
        );
        expect(run.steps.map((step) => step.error)).toEqual([null, null]);
        expect(new URL(run.final.result.final_url).pathname).toBe('/input/menu/none');
      }, 60_000);
    });

    describe('a page without a doctype (F684)', () => {
      /** Does the steps on the page: what they said, and what the page heard. */
      const heardBy = async (name: string, actions: readonly FlowAction[]) => {
        await site.reset();
        const run = await withContext(`old-${name}`, (context) =>
          flow(context, {
            behavior: { seed: SEEDS.first, typos: false },
            timeout_ms: 110_000,
            actions: [
              { action: 'goto', url: named(`/input/old?name=${name}`) },
              ...actions,
              { action: 'wait_for', ms: 300 },
            ],
          }),
        );
        const told = (await site.reports()).filter((report) => report['page'] === 'old');
        const of = (what: string) =>
          told.filter((report) => report['what'] === what).map((report) => String(report['of']));
        const found = {
          modes: [...new Set(told.map((report) => report['mode']))],
          errors: run.steps.map((step) => step.error).filter((error) => error !== null),
          presses: of('press'),
          keys: of('key'),
          changes: of('change'),
          overs: [...new Set(of('over'))],
        };
        measured('a page without a doctype', { name, ...found });
        return found;
      };

      it('feels the hand on whatever a step is for, a link or not', async () => {
        const found = await heardBy('plain', [
          { action: 'type', selector: '#f', text: 'lamp' },
          { action: 'click', selector: '#b' },
          { action: 'click', selector: '#d' },
          { action: 'hover', selector: '#i' },
          { action: 'assert', selector: '#i:is(:hover)' },
          { action: 'select', selector: '#s', value: 'b' },
        ]);
        expect(found).toMatchObject({ modes: ['BackCompat'], errors: [] });
        expect(found.presses.slice(0, 3)).toEqual(['f', 'b', 'd']);
        expect(found.keys.join(' ')).toMatch(/^l a m p\b/);
        expect(found.keys).not.toContain('Escape');
        expect(found.changes).toEqual(['f=lamp', 's=b']);
        expect(found.overs).toContain('i');
      }, 150_000);

      it('is gone down to an element far below, however the page is laid out', async () => {
        const found = await heardBy('far', [{ action: 'click', selector: '#b' }]);
        expect(found).toMatchObject({ errors: [], presses: ['b'], keys: [] });
      }, 120_000);

      it('has nothing pressed that something of its own lies over', async () => {
        const found = await heardBy('covered', [
          { action: 'click', selector: '#b', timeout_ms: 6000 },
        ]);
        expect(found).toMatchObject({
          errors: ['#b is covered by <div#other>'],
          presses: [],
          keys: [],
        });
      }, 120_000);
    });

    describe('a tab a page uses again by its name (F531)', () => {
      /** Runs the steps on the page, and says what each of the pages there heard. */
      const heardOn = async (name: string, steps: FlowRequest['actions']) => {
        await site.reset();
        const run = await withContext(`named-tab-${name}`, (context) =>
          flow(context, {
            behavior: { seed: SEEDS.first, typos: false },
            timeout_ms: 120_000,
            actions: [
              { action: 'goto', url: named('/named-tab') },
              ...steps,
              { action: 'wait_for', ms: 500 },
            ],
          }),
        );
        const reports = (await site.reports()).filter((report) => report['page'] === 'opener');
        const by = (who: string, type: string, key: string) =>
          reports
            .filter((report) => report['who'] === who && report['type'] === type)
            .sort((one, other) => Number(one['nth']) - Number(other['nth']))
            .map((report) => String(report[key]));
        const heard = (who: string) => [
          by(who, 'mousedown', 'into'),
          by(who, 'keydown', 'key').join(''),
        ];
        const found = {
          errors: run.steps.map((step) => step.error).filter((error) => error !== null),
          own: heard('opener'),
          tab: heard('opened'),
          frame: heard('frame'),
          // What the page is told of its focus and of being shown, and its presses between.
          told: reports
            .filter((report) => report['who'] === 'seen')
            .sort((one, other) => Number(one['at']) - Number(other['at']))
            .map((report) => `${String(report['type'])}@${String(report['target'])}`),
        };
        measured('a tab used again by its name', { name, ...found });
        return found;
      };
      const click = (id: string) => ({ action: 'click', selector: `#${id}` }) as const;
      const rest = (ms: number) => ({ action: 'wait_for', ms }) as const;
      const none = [[], ''];

      it('hears nothing of the flow, whose steps stay on its page', async () => {
        for (const how of ['link', 'script', 'late']) {
          const found = await heardOn(how, [
            ...[click(how), rest(2000), click('count'), click(how)],
            // The tab `late` shows comes while the hand is on its way.
            ...(how === 'late' ? [] : [rest(1500)]),
            click('count'),
            { action: 'type', selector: '#q', text: 'lantern' },
            { action: 'press', key: 'a' },
          ]);
          expect({ how, ...found, told: null }).toEqual({
            how,
            errors: [],
            own: [[how, 'count', how, 'count', 'q'], 'lanterna'],
            tab: none,
            frame: none,
            told: null,
          });
        }
      }, 240_000);

      it('makes the flow tell the page nothing where it is not used again', async () => {
        const found = await heardOn('once', [
          ...[click('script'), rest(2000), click('count'), rest(500), click('count')],
          { action: 'type', selector: '#q', text: 'lantern' },
          ...[click('frame'), { action: 'press', key: 'a' } as const],
        ]);
        expect({ ...found, told: null }).toEqual({
          errors: [],
          own: [['script', 'count', 'count', 'q'], 'lantern'],
          tab: none,
          frame: [['inner'], 'a'],
          told: null,
        });
        // From the first press after the page is back to the one that gives the frame the focus.
        const from = found.told.indexOf('mousedown@count');
        const to = found.told.indexOf('mousedown@q');
        expect(from).toBeGreaterThan(0);
        expect(to).toBeGreaterThan(from);
        const page = found.told.slice(from, to).filter((told) => /@(window|#document)$/.test(told));
        expect(page).toEqual([]);
      }, 120_000);

      it('fails a text whose letters it had, or the page has them all', async () => {
        // The field's first key shows the tab again.
        const { errors, own } = await heardOn('typing', [
          ...[click('script'), rest(2000)],
          { action: 'type', selector: '#own', text: 'lantern' },
        ]);
        if (errors.length === 0) {
          expect(own[1]).toBe('lantern');
        } else {
          expect(errors[0]).toMatch(/^something came in front of the page as the text was typed: /);
        }
      }, 120_000);
    });

    describe('scrolls to where it is asked, on any page that scrolls (F530)', () => {
      const scrolls = (name: string) =>
        named(`/scrolls?name=${name.replace('old-', '')}${name.startsWith('old-') ? '&old' : ''}`);
      /** Where the page says it is: how far down of what it can be scrolled. */
      const placeIn = (dom: string | null | undefined) =>
        Number(/<output id="at"[^>]*>([^<]*)</.exec(dom ?? '')?.[1] ?? Number.NaN);
      /** Scrolls to each depth in turn, and says where the page was after each. */
      const placesOf = async (
        name: string,
        depths: readonly number[],
        human = true,
        timeout_ms = 90_000,
      ) =>
        withContext(`scrolls-${name}-${String(human)}`, async (context) => {
          const { steps } = await flow(context, {
            behavior: { seed: SEEDS.first, typos: false },
            timeout_ms: 290_000,
            actions: [
              { action: 'goto', url: scrolls(name) },
              ...depths.flatMap((depth): FlowAction[] => [
                { action: 'scroll', depth, timeout_ms, human },
                { action: 'wait_for', ms: 700 },
                { action: 'extract', capture: DOM },
              ]),
            ],
          });
          const places = steps
            .filter((step) => step.action === 'extract')
            .map((step) => placeIn(step.capture?.dom_html));
          const errors = steps.map((step) => step.error).filter((error) => error !== null);
          const took = steps
            .filter((step) => step.action === 'scroll')
            .map((step) => step.duration_ms);
          measured('a scroll step', { name, human, depths, places, took, errors });
          expect(errors).toEqual([]);
          expect(places).toHaveLength(depths.length);
          return places;
        });
      const near = (places: readonly number[], depths: readonly number[]) => {
        for (const [nth, depth] of depths.entries()) {
          expect(Math.abs((places[nth] ?? Number.NaN) - depth), String(nth)).toBeLessThan(0.05);
        }
      };

      it('goes up to a place above, and to the very top', async () => {
        const places = await placesOf('long', [0.9, 0.3, 0]);
        near(places, [0.9, 0.3, 0]);
        expect(places[2]).toBe(0);
      }, 300_000);

      it('scrolls the box a page scrolls in, down and up, by hand and by the driver', async () => {
        for (const human of [true, false]) {
          const places = await placesOf('app', [0.8, 0.2, 0], human);
          near(places, [0.8, 0.2, 0]);
          expect(places[2]).toBe(0);
        }
      }, 400_000);

      // Its wheel moved the page after the step had said `ok`, and the next one came on top of it.
      it('ends the driver’s scroll once the wheel has moved a page that drew nothing for a while (F743)', async () => {
        const places = await placesOf('long&pause=2500', [0.8, 0.2, 0], false);
        near(places, [0.8, 0.2, 0]);
        expect(places[2]).toBe(0);
      }, 200_000);

      it('scrolls a page without a doctype, by hand and by the driver (F684)', async () => {
        for (const name of ['old-long', 'old-placed']) {
          for (const human of [true, false]) {
            near(await placesOf(name, [1, 0.3], human), [1, 0.3]);
          }
        }
      }, 400_000);

      it('goes on past boxes that take the wheel, in a flow and in a visit', async () => {
        near(await placesOf('boxes', [0.8, 0.1]), [0.8, 0.1]);
        await withContext('scrolls-visit', async (context) => {
          for (const name of ['boxes', 'app']) {
            const { behavior, error } = await go(context, scrolls(name), {
              dwell_ms: 500,
              behavior: {
                seed: SEEDS.first,
                scroll_depth: 0.8,
                patience_ms: 60_000,
                wander: false,
              },
            });
            measured('a visit of a page with boxes', { name, behavior });
            expect(error).toBeNull();
            expect(behavior?.scroll_ended_by, name).toBe('depth');
            expect(behavior?.scroll_reached, name).toBeGreaterThan(0.75);
            expect(behavior?.scroll_reached, name).toBeLessThan(0.87);
          }
        });
      }, 400_000);

      it('rests for the text a list shows, not for what it hides (F630)', async () => {
        // Either way a hand that read what is hidden would be on its way still.
        const places = await placesOf('lists', [0.8], true, 60_000);
        await withContext('scrolls-lists', async (context) => {
          const { behavior, error } = await go(context, scrolls('lists'), {
            dwell_ms: 500,
            behavior: {
              seed: SEEDS.first,
              scroll_depth: 0.8,
              patience_ms: 60_000,
              wander: false,
            },
          });
          measured('a visit of a page with lists', { behavior });
          near(places, [0.8]);
          expect(error).toBeNull();
          expect(behavior?.scroll_ended_by).toBe('depth');
        });
      }, 240_000);

      it('reads on from where an address opened the page, and does not go up', async () => {
        await withContext('scrolls-named-place', async (context) => {
          const { behavior } = await go(context, `${scrolls('long')}#low`, {
            dwell_ms: 500,
            behavior: { seed: SEEDS.first, scroll_depth: 0.2, patience_ms: 20_000, wander: false },
          });
          expect(behavior).toMatchObject({ notches: 0, scroll_ended_by: 'depth' });
          expect(behavior?.scroll_reached).toBeGreaterThan(0.5);
        });
      }, 60_000);
    });

    it('keeps a tab its page opened behind the flow’s page, reports it, and closes it with the flow (F184)', async () => {
      await site.reset();
      const opened = named('/opener/new');
      const ended = await withContext('opener', async (context) => {
        // The round's flow (flows-02): a link that opens a tab, a wait,
        // then a click and typed text meant for the flow's own page.
        const run = await flow(context, {
          behavior: { seed: SEEDS.first, typos: false },
          timeout_ms: 120_000,
          actions: [
            { action: 'goto', url: named('/opener/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'click', selector: '#blank' },
            { action: 'wait_for', ms: 2500 },
            { action: 'click', selector: '#q' },
            // The round's text: its doubled letter is two presses since F202.
            { action: 'type', selector: '#q', text: 'hello' },
          ],
        });
        const at = Date.now();
        expect(run.steps.map((step) => [step.action, step.ok, step.error])).toEqual(
          ['goto', 'wait_for', 'click', 'wait_for', 'click', 'type'].map((action) => [
            action,
            true,
            null,
          ]),
        );
        // The tab is reported once, by the step in which the browser
        // reported it: the click, or the wait after it.
        expect(run.steps.flatMap((step) => step.opened_tabs)).toEqual([opened]);
        expect(run.steps.slice(4).flatMap((step) => step.opened_tabs)).toEqual([]);
        // The page the flow ended on is the flow's page, not the tab.
        expect(run.final.result.final_url).toBe(named('/opener/'));
        return at;
      });
      // Every beacon has come once five keys are in, or after a while.
      let reports: Record<string, unknown>[] = [];
      for (let look = 0; look < 30; look += 1) {
        reports = (await site.reports()).filter((entry) => entry['page'] === 'opener');
        if (reports.filter((entry) => entry['type'] === 'keydown').length >= 5) {
          break;
        }
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
      const heard = (who: string, type: string) =>
        reports.filter((entry) => entry['who'] === who && entry['type'] === type);
      measured('what each page heard', {
        opener: reports.filter((entry) => entry['who'] === 'opener').map((entry) => entry['type']),
        opened: reports
          .filter((entry) => entry['who'] === 'opened' && entry['type'] !== 'alive')
          .map((entry) => entry['type']),
      });
      // Every key and every press reached the flow's page; the tab heard none.
      expect(heard('opener', 'keydown').map((entry) => entry['key'])).toEqual([
        'h',
        'e',
        'l',
        'l',
        'o',
      ]);
      expect(heard('opener', 'mousedown').length).toBeGreaterThanOrEqual(3);
      expect(heard('opened', 'keydown')).toEqual([]);
      expect(heard('opened', 'mousedown')).toEqual([]);
      // The tab was open while the flow ran, and ran no more once it ended.
      expect(heard('opened', 'alive').length).toBeGreaterThan(0);
      await new Promise((resolve) => setTimeout(resolve, 1500));
      const late = (await site.reports()).filter(
        (entry) =>
          entry['page'] === 'opener' &&
          entry['type'] === 'alive' &&
          typeof entry['at'] === 'number' &&
          entry['at'] > ended + 300,
      );
      expect(late).toEqual([]);
    });

    it("gives two personas two hands, each a person's", async () => {
      // The two personas of this suite were picked so that their typing
      // differs more than one person's does from one run to the next.
      const profiles = [motorProfile(persona.seed), motorProfile(otherPersona.seed)];
      expect(profiles[0]?.id).not.toBe(profiles[1]?.id);
      const text = 'the quick brown fox jumps over the lazy dog and runs on';
      const medians: number[] = [];
      for (const [index, document] of [persona, otherPersona].entries()) {
        const run = await withContext(
          `hands-${index}`,
          (context) =>
            flow(context, {
              behavior: { seed: SEEDS.first },
              timeout_ms: 200_000,
              actions: [
                { action: 'goto', url: named('/input/') },
                { action: 'type', selector: '#field', text },
                { action: 'wait_for', ms: 400 },
                { action: 'extract', capture: DOM },
              ],
            }),
          { document, change: { persona_id: `0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d${80 + index}` } },
        );
        const measured = inputStatistics(
          inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null),
        );
        expect(run.final.behavior?.profile_id).toBe(profiles[index]?.id);
        expect(measured.medianKeyInterval).toBeGreaterThan(HUMAN_BOUNDS.keyIntervalMs[0]);
        expect(measured.medianKeyInterval).toBeLessThan(HUMAN_BOUNDS.keyIntervalMs[1]);
        // What the page measures is what the profile says, within a busy machine's slack.
        expect(
          Math.abs(measured.medianKeyInterval - (profiles[index]?.typing.interval ?? 0)),
        ).toBeLessThan(25);
        medians.push(measured.medianKeyInterval);
      }
      const planned = Math.abs(
        (profiles[0]?.typing.interval ?? 0) - (profiles[1]?.typing.interval ?? 0),
      );
      expect(planned).toBeGreaterThan(30);
      expect(Math.abs((medians[0] ?? 0) - (medians[1] ?? 0))).toBeGreaterThan(planned - 25);
    });

    it('names the address a click sent the tab to that never answered (QA round three, flows-04)', async () => {
      const run = await withContext('flow-onward', (context) =>
        flow(context, {
          timeout_ms: 30_000,
          actions: [
            { action: 'goto', url: named('/onward?ms=30000') },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
          ],
        }),
      );
      // The tab still shows the page it was on; the timeout is the
      // address it was sent to, which the result names.
      expect(run.final.result.final_url).toBe(named('/onward?ms=30000'));
      expect(run.final.result.unanswered_url).toBe(named('/slow?ms=30000'));
      // Chrome reads nothing of a tab that waits for its next document,
      // and the flow's reads wait for it in Firefox too (F235): a timeout
      // of where it was sent, which Kage books there, and no stuck renderer
      // (QA round four, flow-01).
      expect(run.steps.map((step) => [step.action, step.ok])).toEqual([
        ['goto', true],
        ['click', true],
      ]);
      expect(run.final.result.error).toMatchObject({ code: 'timeout' });
      expect(run.final.result.error?.message).toContain(named('/slow?ms=30000'));
      // A page whose every navigation was answered names none.
      const answered = await withContext('flow-answered', (context) =>
        flow(context, {
          timeout_ms: 30_000,
          actions: [{ action: 'goto', url: named('/landing') }],
        }),
      );
      expect(answered.final.result.unanswered_url).toBeNull();
    });

    it('names the address a click sent the tab to that never answered, with a step after the click (QA round four, flow-01)', async () => {
      // The page the click leads to answers long after the read limit: a
      // read the next steps or the capture make while the tab waits for it
      // must not take the page for one whose renderer is stuck.
      const slow = named('/slow?ms=30000');
      for (const [name, onward] of [
        ['flow-onward-later', '/onward?ms=30000'],
        ['flow-onward-later-redirect', '/onward?ms=30000&via=redirect'],
      ] as const) {
        const run = await withContext(name, (context) =>
          flow(context, {
            timeout_ms: 40_000,
            actions: [
              { action: 'goto', url: named(onward) },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
              { action: 'wait_for', ms: 200 },
            ],
          }),
        );
        const steps = JSON.stringify(
          run.steps.map((step) => [step.action, step.error, step.duration_ms]),
        );
        expect(
          run.steps.map((step) => [step.action, step.ok]),
          steps,
        ).toEqual([
          ['goto', true],
          ['click', true],
          ['wait_for', true],
        ]);
        // The click passes on once the navigation started: nothing after it
        // waits on the page the tab was sent to (the step took 12.9 s when
        // a look at the focus waited out the read limit).
        expect(run.steps[1]?.duration_ms ?? Infinity, steps).toBeLessThan(8000);
        expect(run.final.result.final_url).toBe(named(onward));
        expect(run.final.result.unanswered_url).toBe(slow);
        const error = run.final.result.error;
        expect(error?.message ?? '').not.toContain('renderer is stuck');
        // Chrome answers no read while the tab waits for the next
        // document, and the flow's reads wait for it in Firefox too
        // (F235): the page did not arrive, a timeout of where it was sent.
        expect(error).toMatchObject({ code: 'timeout' });
        expect(error?.message).toContain(slow);
      }
    });

    it('fails a step that reads the page while the tab waits for where a click sent it as that address timing out (QA round four, flow-01)', async () => {
      const slow = named('/slow?ms=30000');
      const run = await withContext('flow-onward-assert', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: named('/onward?ms=30000') },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            { action: 'assert', text_contains: 'Onward' },
          ],
        }),
      );
      expect(run.final.result.unanswered_url).toBe(slow);
      // The step reports what kept it from the page, as a navigation's
      // timeout, which Kage books to the address that never answered: in
      // Firefox too, whose page before would answer the read (F235).
      const step = run.steps.at(-1);
      // The hand's click itself takes its usual time (41a88333 gave it room).
      expect(run.steps.find((done) => done.action === 'click')?.duration_ms ?? 0).toBeLessThan(
        5000,
      );
      expect(step).toMatchObject({ action: 'assert', ok: false });
      expect(step?.error ?? '').toMatch(/^timeout: /);
      expect(step?.error).toContain(slow);
      expect(run.final.result.error).toMatchObject({ code: 'timeout' });
    });

    it('fails a step that waits for the page a click sent the tab to, which never came, as that address timing out (QA round four, flow-01)', async () => {
      const slow = named('/slow?ms=30000');
      const run = await withContext('flow-onward-wait-url', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: named('/onward?ms=30000') },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            // Longer than the read limit: the page's time is over when the
            // step fails (review of #112).
            { action: 'wait_for', url: '**/slow*', timeout_ms: 11_000 },
          ],
        }),
      );
      const step = run.steps.at(-1);
      // The hand's click itself takes its usual time (41a88333 gave it room).
      expect(run.steps.find((done) => done.action === 'click')?.duration_ms ?? 0).toBeLessThan(
        5000,
      );
      expect(step).toMatchObject({ action: 'wait_for', ok: false });
      expect(run.final.result.unanswered_url).toBe(slow);
      // The page did not arrive: a timeout of where the tab was sent, in
      // front of the step's own words, which Kage books to that address,
      // in both browsers (F235).
      expect(step?.error ?? '').toMatch(/^timeout: /);
      expect(step?.error).toContain(slow);
      expect(step?.error).toContain('the URL did not match');
    });

    it('waits for an element of the page a click led to as long as the step has, however late that page comes (F687)', async () => {
      const waitFor = (profile: string, ms: number, wait: { timeout_ms?: number }) =>
        withContext(profile, (context) =>
          flow(context, {
            timeout_ms: 60_000,
            actions: [
              { action: 'goto', url: named(`/onward?ms=${String(ms)}`) },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
              { action: 'wait_for', selector: 'h1', ...wait },
            ],
          }),
        );
      // Past the read limit, and within the time a step has by itself.
      const late = await waitFor('flow-onward-late', 14_000, {});
      expect(late.steps.at(-1), JSON.stringify(late.steps)).toMatchObject({
        action: 'wait_for',
        ok: true,
      });
      expect(late.steps.at(-1)?.duration_ms ?? 0).toBeGreaterThan(8000);
      expect(late.final.result).toMatchObject({
        final_url: named('/slow?ms=14000'),
        error: null,
        unanswered_url: null,
      });
      // One that does not come in the step's time is that address's timeout.
      const slow = named('/slow?ms=40000');
      const never = await waitFor('flow-onward-never', 40_000, { timeout_ms: 13_000 });
      const step = never.steps.at(-1);
      expect(step).toMatchObject({ action: 'wait_for', ok: false });
      expect(step?.duration_ms ?? 0).toBeGreaterThan(12_500);
      expect(step?.error ?? '').toMatch(/^timeout: /);
      expect(step?.error).toContain(slow);
      expect(step?.error).toContain('no element matched h1 within');
      expect(never.final.result).toMatchObject({
        error: { code: 'timeout' },
        unanswered_url: slow,
      });
    });

    it('counts a redirect that comes during a step from when the click sent the tab on (the second review of #112)', async () => {
      const slow = named('/slow?ms=30000');
      // The link's address answers its redirect only 6 s after the click,
      // which takes less than 5 s, so while the next step waits: counted
      // from the hop, or as a navigation of the step's own, the page would
      // not be out of time when the step fails.
      const hop = `/redirect/slow?ms=6000&to=${encodeURIComponent('/slow?ms=30000')}`;
      const run = await withContext('flow-onward-slow-hop', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: named(`/onward?to=${encodeURIComponent(hop)}`) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            { action: 'wait_for', url: '**/slow*', timeout_ms: 11_000 },
          ],
        }),
      );
      const step = run.steps.at(-1);
      // The hop comes during the next step only if the click ended before it.
      expect(run.steps.find((done) => done.action === 'click')?.duration_ms ?? 0).toBeLessThan(
        5000,
      );
      expect(step).toMatchObject({ action: 'wait_for', ok: false });
      expect(run.final.result.unanswered_url).toBe(slow);
      // One navigation, its redirect included, under way since the click,
      // in both browsers (F235).
      expect(step?.error ?? '').toMatch(/^timeout: /);
      expect(step?.error).toContain(slow);
    });

    it('reports a redirect that names no address as the browser shows it (the third review of #112)', async () => {
      const run = await withContext('flow-redirect-empty', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: named(`/onward?to=${encodeURIComponent('/redirect/empty')}`) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            // Past the read limit from the click: the tab waits for nothing.
            { action: 'wait_for', ms: 11_000 },
            { action: 'assert', text_contains: 'Nowhere to go' },
          ],
        }),
      );
      if (subject.name !== 'chromium') {
        // Firefox shows its own error page in place of such an answer.
        expect(run.final.ok).toBe(false);
        expect(run.final.result.final_url).toBe(named('/redirect/empty'));
        expect(run.final.result.error).toMatchObject({ code: 'navigation_failed' });
        return;
      }
      // Chrome follows nothing and shows the answer's page.
      expect(
        run.steps.map((step) => [step.action, step.error]),
        JSON.stringify(run.final.result.error),
      ).toEqual([
        ['goto', null],
        ['click', null],
        ['wait_for', null],
        ['assert', null],
      ]);
      expect(run.final.result.error).toBeNull();
    });

    it('gives the page as much of the window on every start of a profile (F279)', async () => {
      // How much of the window the browser's own bars take, as the page reads it.
      const bars: unknown[] = [];
      for (let start = 0; start < 3; start += 1) {
        await site.reset();
        await withContext('window-starts', (context) =>
          go(context, secure('/launch.html'), {
            wait: { until: 'load', selector: 'body[data-done]' },
          }),
        );
        bars.push((await site.reports()).find((report) => report['page'] === 'launch')?.['chrome']);
      }
      measured('the browser’s bars over three starts of a profile', { bars });
      // Firefox showed the bar that offers the session before on the second
      // start, above the page: 50 pixels more (F279).
      expect(bars).toEqual([bars[0], bars[0], bars[0]]);
      expect(typeof bars[0]).toBe('number');
      if (subject.name === 'firefox') {
        // A stock Firefox's tab strip and toolbar at a scale of 1.
        expect(bars[0]).toBe(85);
      }
    });

    it('fails a wait for an element or an address at once where a click sent the tab where the browser shows its own error page (F273)', async () => {
      // The test proxy refuses every tunnel: the browser shows its own page.
      const gone = 'https://gone.kage.test/away';
      for (const wait of [
        { action: 'wait_for', selector: '#never', timeout_ms: 8000 },
        { action: 'wait_for', url: '**/never', timeout_ms: 8000 },
      ] as const) {
        const run = await withContext('flow-error-page-wait', (context) =>
          flow(context, {
            timeout_ms: 40_000,
            actions: [
              { action: 'goto', url: named(`/onward?to=${encodeURIComponent(gone)}`) },
              // Nothing watches where the driver's own click leads.
              { action: 'click', selector: '#onward', human: false, timeout_ms: 8000 },
              wait,
            ],
          }),
        );
        const which = JSON.stringify(run.steps.map((step) => [step.action, step.error]));
        const step = run.steps.find((done) => !done.ok);
        expect(step?.action, which).toBe('wait_for');
        expect(step?.error ?? '', which).toMatch(/^navigation_failed: the browser could not load /);
        expect(step?.error, which).toContain(gone);
        // Not the step's 8 s.
        expect(step?.duration_ms ?? Infinity, which).toBeLessThan(4000);
      }
    });

    it('fails a click that led to the browser’s own page in place of the answer, and names the address (F582, F731)', async () => {
      // An error with nothing in it: also what a proxy says of a site that
      // broke off a plain request before its answer.
      const empty = named('/status/empty-403');
      for (const [road, to] of [
        ['link', empty],
        ['redirect', named(`/guard/redirect?to=${encodeURIComponent(empty)}`)],
      ] as const) {
        for (const goesOn of [true, false]) {
          const run = await withContext('flow-replaced-answer', (context) =>
            flow(context, {
              timeout_ms: 40_000,
              capture: DOM,
              actions: [
                { action: 'goto', url: named(`/onward?to=${encodeURIComponent(to)}`) },
                { action: 'click', selector: '#onward', timeout_ms: 8000 },
                ...(goesOn ? [{ action: 'extract', capture: DOM } as const] : []),
              ],
            }),
          );
          const which = `${road} ${String(goesOn)} ${JSON.stringify([run.steps, run.final])}`;
          expect(run.final.result, which).toMatchObject({
            final_url: empty,
            status: 403,
            title: null,
            dom_html: null,
            error: { code: 'navigation_failed' },
          });
          expect(run.final.result.documents.at(-1), which).toBe(empty);
          // The flow ends at the click, in both browsers, and at once.
          expect(
            run.steps.map((step) => [step.action, step.ok]),
            which,
          ).toEqual([
            ['goto', true],
            ['click', false],
          ]);
          const click = run.steps[1];
          expect(click?.error ?? '', which).toMatch(
            /^navigation_failed: the browser could not load /,
          );
          expect(click?.duration_ms ?? Infinity, which).toBeLessThan(4000);
          for (const said of [click?.error, run.final.result.error?.message]) {
            expect(said, which).toContain(empty);
          }
        }
      }
      // An error with a page of its own is a page like any other.
      const missing = named('/status/404');
      const run = await withContext('flow-replaced-answer', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          capture: DOM,
          actions: [
            { action: 'goto', url: named(`/onward?to=${encodeURIComponent(missing)}`) },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
          ],
        }),
      );
      expect(run.steps[1], JSON.stringify(run.steps)).toMatchObject({ ok: true, error: null });
      expect(run.final.result).toMatchObject({ final_url: missing, status: 404, error: null });
    });

    it('fails every step on the browser’s own error page, at once, where that page came after the click (F737)', async () => {
      const gone = named('/status/empty?status=404&ms=2500');
      await withContext('flow-on-error-page', async (context) => {
        const never = { selector: '#never', timeout_ms: 8000 } as const;
        for (const [there, step] of [
          [true, { action: 'scroll', depth: 0.5 }],
          [true, { action: 'scroll', depth: 0.5, human: false }],
          [true, { action: 'press', key: 'Tab' }],
          [true, { action: 'press', key: 'Tab', human: false }],
          [true, { action: 'click', ...never }],
          [true, { action: 'assert', selector: 'body' }],
          // The page comes as the step waits for its element.
          [false, { action: 'click', ...never }],
          [false, { action: 'hover', ...never }],
          [false, { action: 'type', text: 'cars', ...never }],
          [false, { action: 'select', value: 'cars', ...never }],
        ] as const) {
          const run = await flow(context, {
            timeout_ms: 40_000,
            capture: DOM,
            actions: [
              { action: 'goto', url: named(`/onward?to=${encodeURIComponent(gone)}`) },
              // Nothing watches where the driver's own click leads.
              { action: 'click', selector: '#onward', human: false, timeout_ms: 8000 },
              ...(there ? [{ action: 'wait_for', ms: 3500 } as const] : []),
              step,
            ],
          });
          const steps = run.steps.map((done) => [
            done.action,
            done.ok,
            done.duration_ms,
            done.error,
          ]);
          const which = JSON.stringify([there, step, steps, run.final.result]);
          const last = run.steps.at(-1);
          expect(run.steps, which).toHaveLength(there ? 4 : 3);
          expect(last?.ok, which).toBe(false);
          expect(last?.error ?? '', which).toMatch(
            /^navigation_failed: the browser could not load /,
          );
          expect(last?.error, which).toContain(gone);
          // Not the step's 8 s.
          expect(last?.duration_ms ?? Infinity, which).toBeLessThan(there ? 1500 : 5000);
          expect(run.final, which).toMatchObject({
            ok: false,
            result: {
              final_url: gone,
              status: 404,
              dom_html: null,
              error: { code: 'navigation_failed' },
            },
          });
        }
      });
    });

    it('lets a wait for a time and a capture be on that page, whose capture says what it is (F737)', async () => {
      const gone = named('/status/empty?status=404&ms=2500');
      const page = { format: 'png', full_page: false } as const;
      const run = await withContext('flow-captures-error-page', (context) =>
        flow(context, {
          timeout_ms: 60_000,
          capture: DOM,
          actions: [
            { action: 'goto', url: named(`/onward?to=${encodeURIComponent(gone)}`) },
            { action: 'click', selector: '#onward', human: false, timeout_ms: 8000 },
            { action: 'wait_for', ms: 3500 },
            { action: 'wait_for', network_idle: true, timeout_ms: 8000 },
            { action: 'extract', capture: DOM },
            { action: 'screenshot', options: page },
            { action: 'pdf', options: {} },
          ],
        }),
      );
      const which = JSON.stringify([run.steps, run.final]);
      expect(
        run.steps.map((step) => [step.action, step.ok]),
        which,
      ).toEqual([
        ['goto', true],
        ['click', true],
        ['wait_for', true],
        ['wait_for', true],
        ['extract', true],
        ['screenshot', true],
        ['pdf', true],
      ]);
      for (const result of [...run.steps.slice(4).map((step) => step.capture), run.final.result]) {
        expect(result, which).toMatchObject({
          final_url: gone,
          status: 404,
          title: null,
          dom_html: null,
          screenshot: null,
          pdf: null,
          error: { code: 'navigation_failed' },
        });
      }
    });

    it('fails a click that led to an error answer that names a file, and reports that answer (F735)', async () => {
      await withContext('flow-error-file', async (context) => {
        const file = named('/status/file?status=404&by=name');
        for (const human of [true, false]) {
          for (const to of [file, named(`/guard/redirect?to=${encodeURIComponent(file)}`)]) {
            const run = await flow(context, {
              timeout_ms: 40_000,
              capture: DOM,
              actions: [
                { action: 'goto', url: named(`/onward?to=${encodeURIComponent(to)}`) },
                { action: 'click', selector: '#onward', human, timeout_ms: 8000 },
                // Nothing watches where the driver's own click leads.
                ...(human ? [] : [{ action: 'wait_for', selector: '#never' } as const]),
              ],
            });
            const steps = run.steps.map((done) => [
              done.action,
              done.ok,
              done.duration_ms,
              done.error,
              done.opened_tabs,
            ]);
            const which = JSON.stringify([human, to, steps, run.final]);
            measured('a click to an error that names a file', { human, to, steps });
            const last = run.steps.at(-1);
            expect(last?.ok, which).toBe(false);
            expect(last?.error ?? '', which).toMatch(
              /^navigation_failed: the browser could not load /,
            );
            expect(last?.error, which).toContain(file);
            expect(last?.duration_ms ?? Infinity, which).toBeLessThan(human ? 3000 : 1500);
            expect(run.final, which).toMatchObject({
              ok: false,
              result: {
                final_url: file,
                status: 404,
                dom_html: null,
                unanswered_url: null,
                error: {
                  code: 'navigation_failed',
                  message: 'the browser saves no file that came with an error (404)',
                },
              },
            });
            expect(run.final.result.documents.at(-1), which).toBe(file);
          }
        }
      });
    });

    it('gives the page a flow’s last click led to once it has loaded, also by a redirect (F730), and where it answers late (F732)', async () => {
      // Its `load` waits for a stylesheet.
      const late = named('/late-sheet/page?ms=400');
      const by = `to=${encodeURIComponent(late)}`;
      // The slow one answers once the click’s own watch is over.
      for (const to of [
        late,
        named(`/guard/redirect?${by}`),
        named(`/redirect/slow?ms=1500&${by}`),
        // The first redirect answers at once, and the page long after it.
        named(`/guard/redirect?to=${encodeURIComponent(named(`/redirect/slow?ms=1500&${by}`))}`),
      ]) {
        for (let round = 0; round < 3; round += 1) {
          const run = await withContext('flow-click-load', (context) =>
            flow(context, {
              timeout_ms: 40_000,
              capture: DOM,
              actions: [
                { action: 'goto', url: named(`/onward?to=${encodeURIComponent(to)}`) },
                { action: 'click', selector: '#onward', timeout_ms: 8000 },
              ],
            }),
          );
          const which = `${to} ${JSON.stringify([run.steps, run.final])}`;
          expect(run.final.result, which).toMatchObject({
            final_url: late,
            status: 200,
            error: null,
          });
          expect(run.final.result.dom_html, which).toContain('id="late"');
          expect(run.final.result.timing.load_ms, which).not.toBeNull();
        }
      }
    });

    it('goes on with the page a click’s link was followed from where the link redirects to an app (F300)', async () => {
      const app = named(`/guard/redirect?to=${encodeURIComponent('whatsapp://send?text=hi')}`);
      const page = named(`/onward?to=${encodeURIComponent(app)}`);
      const run = await withContext('flow-app-redirect', (context) =>
        flow(context, {
          timeout_ms: 60_000,
          capture: DOM,
          actions: [
            { action: 'goto', url: page },
            { action: 'click', selector: '#onward', timeout_ms: 15_000 },
            { action: 'wait_for', selector: '#onward', timeout_ms: 8000 },
            { action: 'wait_for', url: page, timeout_ms: 8000 },
            { action: 'assert', selector: '#onward' },
          ],
        }),
      );
      expect(run.steps.map((step) => [step.action, step.error])).toEqual([
        ['goto', null],
        ['click', null],
        ['wait_for', null],
        ['wait_for', null],
        ['assert', null],
      ]);
      expect(run.final.result).toMatchObject({ final_url: page, status: 200, error: null });
      expect(run.final.result.dom_html).toContain('id="onward"');
    });

    it.runIf(subject.name === 'firefox')(
      'ends the driver’s click on a link the site redirects to a mail address, as on a plain one (F573)',
      async () => {
        const mail = 'mailto:someone@shop.example';
        const redirected = `/guard/redirect?to=${encodeURIComponent(mail)}`;
        const own = 20_000;
        for (const to of [mail, redirected]) {
          const page = named(`/onward?to=${encodeURIComponent(to)}`);
          const run = await withContext('flow-mail-click', (context) =>
            flow(context, {
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: page },
                { action: 'click', selector: '#onward', human: false, timeout_ms: own },
                { action: 'click', selector: '#onward', human: false, timeout_ms: own },
              ],
            }),
          );
          measured('a mail address clicked by the driver', { to, steps: run.steps });
          // Firefox's choice of an app may come only as the step is over: the next one meets it.
          const step = run.steps.find((done) => !done.ok);
          expect([to, step?.error]).toEqual([
            to,
            "a window of the browser's stays in front of the flow's page",
          ]);
          // Where it comes right before the driver presses, the page hears neither the press nor
          // the release, and the driver waits 5 s for each: within the step's time all the same (F685).
          expect(step?.duration_ms ?? Infinity, to).toBeLessThan(own);
          expect(run.final.result.final_url).toBe(page);
        }
      },
    );

    it.runIf(subject.name === 'firefox')(
      'goes on waiting for an element to click where the page itself went to a mail address (F573)',
      async () => {
        const mail = `/guard/redirect?to=${encodeURIComponent('mailto:someone@shop.example')}`;
        const run = await withContext('flow-mail-unclicked', (context) =>
          flow(context, {
            timeout_ms: 60_000,
            actions: [
              { action: 'goto', url: named(`/leaves?ms=1500&to=${encodeURIComponent(mail)}`) },
              // It is there and never shows.
              { action: 'click', selector: 'title', human: false, timeout_ms: 6000 },
            ],
          }),
        );
        expect(run.steps.at(-1)?.error).toBe('click did not finish within 6000 ms');
      },
    );

    it('finds an element of a page that sent its tab to a mail address by a redirect', async () => {
      const mail = `/guard/redirect?to=${encodeURIComponent('mailto:someone@shop.example')}`;
      const page = named(`/leaves/stays?to=${encodeURIComponent(mail)}`);
      await withContext('mail-redirected-wait', async (context) => {
        const visit = await go(context, page, {
          wait: { until: 'load', selector: '#later' },
          timeout_ms: 15_000,
        });
        expect(visit).toMatchObject({ final_url: page, error: null });
        expect(visit.timing.total_ms).toBeLessThan(8000);
        const run = await flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: page },
            { action: 'wait_for', selector: '#later', timeout_ms: 15_000 },
          ],
        });
        // Firefox's own choice of an app then stays in front of the page, as after a plain link.
        expect(run.steps[1]?.error).toBe(
          subject.name === 'firefox'
            ? "a window of the browser's stays in front of the flow's page"
            : null,
        );
        expect(run.steps[1]?.duration_ms).toBeLessThan(12_000);
      });
    });

    it('names no app a page opened as an address that never answered', async () => {
      await withContext('app-unanswered', async (context) => {
        for (const app of ['mailto:someone@shop.example', 'tel:+4930123']) {
          const page = named(`/leaves?to=${encodeURIComponent(app)}`);
          const visit = await go(context, page, { wait: { until: 'load', extra_ms: 1500 } });
          expect(visit, app).toMatchObject({
            final_url: page,
            status: 200,
            unanswered_url: null,
            error: null,
          });
        }
        const page = named(`/onward?to=${encodeURIComponent('tel:+4930123')}`);
        const { steps, final } = await flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: page },
            { action: 'click', selector: '#onward' },
          ],
        });
        expect(steps.map((step) => step.error)).toEqual([null, null]);
        expect(final.result).toMatchObject({ final_url: page, unanswered_url: null, error: null });
      });
    });

    it('acts by the driver on an element whose selector only the browser can read (F701)', async () => {
      await withContext('driver-selectors', async (context) => {
        const { steps, final } = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/selectors/form') },
            { action: 'hover', selector: '*|a', human: false },
            { action: 'assert', text_contains: 'came over it' },
            { action: 'type', selector: '[name="q', text: 'a lamp', human: false },
            { action: 'select', selector: ':is(select', value: '2', human: false },
            // The page's own scripts hear nothing of these looks.
            { action: 'assert', text_contains: 'no look heard' },
            { action: 'click', selector: '*|button', human: false },
            { action: 'wait_for', url: '**/landing?*' },
          ],
        });
        expect(steps.map((step) => [step.action, step.error])).toEqual([
          ['goto', null],
          ['hover', null],
          ['assert', null],
          ['type', null],
          ['select', null],
          ['assert', null],
          ['click', null],
          ['wait_for', null],
        ]);
        expect(final.result.final_url).toBe(named('/landing?q=a+lamp&s=2'));
        // One that is there and does not show ends as any other does.
        const hidden = await flow(context, {
          timeout_ms: 30_000,
          actions: [
            { action: 'goto', url: named('/selectors/form') },
            { action: 'click', selector: '*|title', human: false, timeout_ms: 2000 },
          ],
        });
        expect(hidden.steps[1]?.error).toBe('click did not finish within 2000 ms');
      });
    });

    it('lets no wait find the page a click left for an address that refuses the connection (F300)', async () => {
      const gone = 'https://gone.kage.test/away';
      const page = named(`/onward?to=${encodeURIComponent(gone)}`);
      const run = await withContext('flow-refused-wait', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          capture: DOM,
          actions: [
            { action: 'goto', url: page },
            // The driver's click is over before the browser shows its page.
            { action: 'click', selector: '#onward', human: false, timeout_ms: 8000 },
            // The page before has it, and answers for a moment more.
            { action: 'wait_for', selector: '#onward', timeout_ms: 8000 },
          ],
        }),
      );
      const which = JSON.stringify(run.steps.map((step) => [step.action, step.error]));
      const step = run.steps.find((done) => !done.ok);
      expect(step?.error ?? '', which).toMatch(/^navigation_failed: the browser could not load /);
      expect(step?.error, which).toContain(gone);
      expect(step?.duration_ms ?? Infinity, which).toBeLessThan(4000);
      expect(run.final.result).toMatchObject({
        final_url: gone,
        error: { code: 'navigation_failed' },
      });
    });

    it('lets a page read that it has the focus and is shown from its first script: the first page, a fresh tab, the next start (F282)', async () => {
      // A person's page has the focus once an address was entered; Camoufox's driver no
      // longer says so whatever is true (ADR 0021), so the page must have it.
      const pages: unknown[] = [];
      for (let start = 0; start < 2; start += 1) {
        await withContext('shown-from-the-first', async (context) => {
          for (let page = 0; page < 2; page += 1) {
            await site.reset();
            // The second request opens a fresh tab (§10.2).
            await go(context, named(`/opens?how=window&to=%2Fheld&page=${String(page)}`));
            await sleep(300);
            // The page before hears that it lost the focus as the fresh tab opens: not this one.
            const seen = (await site.reports()).filter(
              (report) =>
                report['page'] === 'opener' &&
                report['who'] === 'seen' &&
                String(report['query']).endsWith(`page=${String(page)}`),
            );
            pages.push(
              ['pageshow', 'state'].map((type) => {
                const report = seen.find((each) => each['type'] === type);
                return [type, report?.['visible'], report?.['focus']];
              }),
            );
          }
        });
      }
      measured('what a page reads of its focus from its first script', { pages });
      const shown = [
        ['pageshow', 'visible', true],
        ['state', 'visible', true],
      ];
      expect(pages).toEqual([shown, shown, shown, shown]);
    });

    /** The keys a page heard go down and up, in order. */
    const keysHeardBy = (html: string | null | undefined) =>
      inputReportOf(html ?? null)
        .events.filter((event) => event.type === 'keydown' || event.type === 'keyup')
        .map((event) => `${event.type} ${String(event.key)}`);

    it('gives the first page of a browser the keys, with no click before them (F64)', async () => {
      // As a person's page has them once an address was entered. Of a start and of the next one.
      for (const start of ['the first', 'the next']) {
        await site.reset();
        await withContext('first-keys', async (context) => {
          const tabs = context as unknown as { otherTabs(): readonly unknown[] };
          expect(tabs.otherTabs(), start).toEqual([]);
          const page = go(context, named('/input/'), {
            wait: { until: 'load', selector: 'body[data-ready]' },
            capture: DOM,
            dwell_ms: 6000,
            timeout_ms: 60_000,
            behavior: { seed: SEEDS.first, mode: 'still' },
          });
          const input = await X11Input.open(
            (context as unknown as { parts: { display: string } }).parts.display,
          );
          try {
            await vi.waitFor(
              async () => {
                expect((await askedFor('/input/')).length).toBeGreaterThan(0);
              },
              { timeout: 30_000, interval: 50 },
            );
            await sleep(3000);
            await input.keyDown('z');
            await input.flush();
            await sleep(60);
            await input.keyUp('z');
            await input.flush();
          } finally {
            await input.close();
          }
          const { error, dom_html: html } = await page;
          expect(error, start).toBeNull();
          expect(keysHeardBy(html), start).toEqual(['keydown z', 'keyup z']);
        });
      }
    });

    it('presses a flow’s first key in the page, where nothing was clicked in a new browser (F64)', async () => {
      await withContext('first-press', async (context) => {
        const { steps, final } = await flow(context, {
          behavior: { seed: SEEDS.first },
          capture: DOM,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'wait_for', selector: 'body[data-ready]' },
            { action: 'press', key: 'z' },
            { action: 'wait_for', ms: 600 },
          ],
        });
        expect(steps.filter((step) => !step.ok)).toEqual([]);
        expect(keysHeardBy(final.result.dom_html)).toEqual(['keydown z', 'keyup z']);
      });
    });

    /** Every tab of the browser by the address it shows: a tab whose site has not answered shows nothing. */
    const tabsOf = (context: EngineContext) => subject.tabsOf(context);
    /** The display of the browser's windows. */
    const displayOf = (context: EngineContext) =>
      X11Connection.connect((context as unknown as { parts: { display: string } }).parts.display);
    /** The windows of the display but the menus and lists, bottom first. */
    const windowsOn = async (display: X11Connection) => {
      const shown: number[] = [];
      for (const window of await display.queryTree(display.setup.root)) {
        const state = await display.windowState(window).catch(() => null);
        if (state?.viewable === true && !state.overrideRedirect) {
          shown.push(window);
        }
      }
      return shown;
    };
    /** Waits until so many windows are shown, whatever the machine is at. */
    const windowsShown = async (context: EngineContext, count: number) => {
      const display = await displayOf(context);
      try {
        await vi.waitFor(
          async () => {
            expect((await windowsOn(display)).length).toBeGreaterThanOrEqual(count);
          },
          { timeout: 30_000, interval: 50 },
        );
      } finally {
        display.close();
      }
    };
    /** A step that waits until {@link tell} was called for the nth time. */
    const awaited = (nth = 1) =>
      ({ action: 'wait_for', selector: `[data-told-${nth}]`, timeout_ms: 40_000 }) as const;
    /** Ends the step {@link awaited} of the flow that runs. */
    const tell = (context: EngineContext, nth = 1) =>
      (
        context as unknown as { page: { evaluate(script: string): Promise<unknown> } }
      ).page.evaluate(`document.body.setAttribute('data-told-${nth}', '')`);
    const flowOf = async (
      context: EngineContext,
      actions: FlowRequest['actions'],
      heard: (event: FlowEvent) => void = () => undefined,
    ) => {
      const events: FlowEvent[] = [];
      // With one seed, the looks at the tabs the page opens take the same time.
      await context.flow(
        { capture: NO_CAPTURE, timeout_ms: 60_000, actions, behavior: { seed: SEEDS.first } },
        env,
        (event) => {
          events.push(event);
          heard(event);
        },
      );
      const steps = events.filter((event) => event.type === 'step');
      expect(steps.map((step) => [step.action, step.error])).toEqual(
        actions.map((action) => [action.action, null]),
      );
      return steps.flatMap((step) => step.opened_tabs);
    };
    /**
     * Runs a flow whose step {@link awaited} ends once so many windows are
     * shown, looked for after so many clicks only: as a flow begins, the
     * window of the tab before is still there beside the fresh one's.
     */
    const flowUntilShown = async (
      context: EngineContext,
      { clicks, windows }: { clicks: number; windows: number },
      actions: FlowRequest['actions'],
    ) => {
      let left = clicks;
      let clicked: () => void = () => undefined;
      const shown = new Promise<void>((resolve) => {
        clicked = resolve;
      })
        .then(() => windowsShown(context, windows))
        .then(() => tell(context));
      const flowing = flowOf(context, actions, (event) => {
        if (event.type === 'step' && event.action === 'click') {
          left -= 1;
          if (left === 0) {
            clicked();
          }
        }
      });
      await Promise.all([flowing, shown]);
    };
    /** Sorts what one page told of its keys as it told it: one report may overtake another. */
    const asTold = (one: Record<string, unknown>, other: Record<string, unknown>) =>
      Number(one['nth']) - Number(other['nth']);
    const opens = (how: string, to: string, after = 0) =>
      `/opens?how=${how}&after=${String(after)}&to=${encodeURIComponent(to)}`;
    const press = { action: 'click', selector: '#open', human: false } as const;
    const rest = (ms: number) => ({ action: 'wait_for', ms }) as const;
    const nap = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const asked = async (start: string) =>
      (await site.requests()).filter((request) => request.path.startsWith(start)).length;
    const letGo = async () =>
      (await site.reports()).filter((report) => report['page'] === 'held').length;

    it('closes the tabs a flow’s page opened with the flow, though their site has not answered (F280)', async () => {
      for (const how of ['window', 'noopener', 'link', 'frame']) {
        await withContext(`pending-${how}`, async (context) => {
          await site.reset();
          const page = named(opens(how, '/held?ms=2500'));
          // A press on a frame is the hand's.
          const click = how === 'frame' ? { ...press, human: true } : press;
          expect(await flowOf(context, [{ action: 'goto', url: page }, click, rest(300)])).toEqual(
            [],
          );
          expect([how, await tabsOf(context)]).toEqual([how, [page]]);
          // The next flow, perhaps another caller's, sees nothing of it.
          const next = await flowOf(context, [
            { action: 'goto', url: named('/landing') },
            rest(3000),
          ]);
          expect([how, next, await asked('/held'), await letGo()]).toEqual([how, [], 1, 1]);
        });
      }
    });

    it('closes them with a request that is no flow (F280)', async () => {
      for (const how of ['window', 'noopener']) {
        await withContext(`pending-plain-${how}`, async (context) => {
          await site.reset();
          // The link to the page opens a tab too, as a pop-under does.
          const result = await follow(context, named(opens(how, '/held')), named('/landing'), {
            behavior: { seed: SEEDS.first },
          });
          expect(result).toMatchObject({ error: null, final_url: named('/landing') });
          expect([how, await tabsOf(context)]).toEqual([how, [named('/landing')]]);
          // Closed as it opened: its site may not even have been asked.
          expect(await letGo()).toBe(await asked('/held'));
        });
      }
    });

    it('scrolls the page of a visit though such a tab opened in front of it (F280)', async () => {
      for (const how of ['window', 'noopener']) {
        await withContext(`pending-scroll-${how}`, async (context) => {
          await site.reset();
          // A page that counts what reaches it.
          const tall = named('/input/keys');
          const from = named(`${opens(how, '/held')}&next=/input/keys`);
          const result = await follow(context, from, tall, {
            capture: DOM,
            behavior: { seed: SEEDS.first, scroll_depth: 0.8 },
          });
          expect(result).toMatchObject({ error: null, final_url: tall });
          expect([how, result.behavior?.entry?.outcome]).toEqual([how, 'arrived']);
          const wheels = /id="mouse">(\d+)</.exec(result.dom_html ?? '')?.[1];
          expect(Number(wheels)).toBeGreaterThan(5);
          expect(result.behavior?.scroll_reached).toBeGreaterThan(0.7);
          expect(await tabsOf(context)).toEqual([tall]);
        });
      }
    });

    it('closes a tab a page opens once its request is over, as it opens (F280)', async () => {
      await withContext('pending-late', async (context) => {
        for (const after of [0, 5, 20, 400]) {
          await site.reset();
          const page = named(opens('noopener', '/held', after));
          await flowOf(context, [{ action: 'goto', url: page }, press]);
          await nap(after + 300);
          expect([after, await tabsOf(context)]).toEqual([after, [page]]);
        }
      });
    });

    it('closes a tab whose site answers as it is closed (F280)', async () => {
      await withContext('pending-answers', async (context) => {
        // The answer follows the close about: a little later after a tab that
        // was answered before it was closed, a little sooner after one that
        // was not, so the two come together on a slow machine as on a fast one.
        let ms = 1000;
        const gone: number[] = [];
        for (let turn = 0; turn < 24; turn += 1) {
          await site.reset();
          const held = `/held?ms=${String(ms)}&turn=${String(turn)}`;
          const page = named(opens(turn % 2 === 0 ? 'noopener' : 'window', held));
          await flowOf(context, [{ action: 'goto', url: page }, press, rest(300)]);
          expect([held, await tabsOf(context)]).toEqual([held, [page]]);
          const wasLetGo = await letGo();
          gone.push(wasLetGo);
          ms += wasLetGo === 1 ? -14 : gone.includes(1) ? 9 : 150;
          expect(await flowOf(context, [{ action: 'goto', url: named('/landing') }])).toEqual([]);
        }
        expect([...new Set(gone)].sort()).toEqual([0, 1]);
        expect(context.worn).toBeNull();
      });
    });

    it('keeps such a tab while its flow goes on, and reports it once its site answered (F280)', async () => {
      await withContext('pending-kept', async (context) => {
        await site.reset();
        const page = named(opens('noopener', '/held?ms=1200'));
        const opened = await flowOf(context, [{ action: 'goto', url: page }, press, rest(3000)]);
        expect(opened).toEqual([named('/held?ms=1200')]);
        expect([await letGo(), await tabsOf(context)]).toEqual([0, [page]]);
      });
    });

    /** Types into the flow's page after its button opened a tab, and says what came of it. */
    const typesOn = async (context: EngineContext, page: string, seed = SEEDS.first) => {
      await site.reset();
      const fronts: number[] = [];
      const front = (context as unknown as Fronts).front.bind(context);
      const spy = vi.spyOn(context as unknown as Fronts, 'front').mockImplementation(() => {
        fronts.push(Date.now());
        return front();
      });
      const events: FlowEvent[] = [];
      const actions: FlowRequest['actions'] = [
        { action: 'goto', url: named(page) },
        { action: 'click', selector: '#open' },
        { action: 'type', selector: '#q', text: 'hello' },
      ];
      await context.flow(
        { capture: NO_CAPTURE, timeout_ms: 60_000, actions, behavior: { seed } },
        env,
        (event) => events.push(event),
      );
      spy.mockRestore();
      const reports = (await site.reports()).filter((report) => report['who'] === 'opener');
      const opened = (await site.requests()).find((request) => request.path.startsWith('/held'));
      const steps = events.filter((event) => event.type === 'step');
      return {
        errors: steps.map((step) => step.error),
        keys: reports
          .filter((report) => report['type'] === 'keydown')
          .sort(asTold)
          .map((report) => String(report['key']))
          .join(''),
        presses: reports.filter((report) => report['type'] === 'mousedown').length,
        // How long the empty tab was in front, from its request to the return.
        away: (fronts[0] ?? Number.NaN) - (opened?.at ?? 0),
        fronts: fronts.length,
        tabs: steps.flatMap((step) => step.opened_tabs),
      };
    };
    /**
     * How often the page is put in front for one look at a tab. Chrome's page
     * says that it has the focus whatever is in front of it: it is asked for
     * again before each press while another tab is open, and hears nothing of it (F531).
     */
    const once: unknown = subject.name === 'chromium' ? expect.any(Number) : 1;
    const all = { errors: [null, null, null], keys: 'hello', presses: 2, fronts: once };

    it('presses a key once the page shows something, or says that it does not (F555)', async () => {
      for (const [ms, human, more, error, keys] of [
        [4000, true, {}, null, ['j']],
        [4000, false, {}, null, ['j']],
        // Never, for this step.
        [9000, true, { timeout_ms: 2500 }, 'the page showed nothing within', []],
      ] as const) {
        await withContext(`late-sheet-${String(ms)}-${String(human)}`, async (context) => {
          await site.reset();
          const events: FlowEvent[] = [];
          await context.flow(
            {
              capture: NO_CAPTURE,
              timeout_ms: 60_000,
              behavior: { seed: SEEDS.first },
              actions: [
                { action: 'goto', url: named(`/late-sheet?ms=${String(ms)}`) },
                { action: 'wait_for', selector: '#late' },
                { action: 'press', key: 'j', human, ...more },
                rest(500),
              ],
            },
            env,
            (event) => events.push(event),
          );
          await nap(300);
          const steps = events.filter((event) => event.type === 'step');
          measured('a key for a page that shows nothing yet', {
            ms,
            human,
            steps: steps.map((step) => [step.action, step.error, step.duration_ms]),
          });
          const pressed = steps.find((step) => step.action === 'press');
          expect([ms, human, pressed === undefined ? 'none' : pressed.error]).toEqual([
            ms,
            human,
            error === null ? null : expect.stringContaining(error),
          ]);
          const heard = (await site.reports()).filter((report) => report['type'] === 'keydown');
          expect([ms, human, heard.map((report) => report['key'])]).toEqual([ms, human, keys]);
        });
      }
    });

    it('names a window that closes itself, in the step that opened it (F553)', async () => {
      for (const [how, to] of [
        ['sized', '/closes?ms=0'],
        ['window', '/closes?ms=0'],
        ['noopener', '/closes?ms=900'],
      ] as const) {
        await withContext(`closes-named-${how}`, async (context) => {
          await site.reset();
          const run = async (actions: FlowRequest['actions']) => {
            const named: string[][] = [];
            await flowOf(context, actions, (event) => {
              if (event.type === 'step') {
                named.push(event.opened_tabs);
              }
            });
            return named;
          };
          const first = await run([
            { action: 'goto', url: named(opens(how, to)) },
            { action: 'click', selector: '#open' },
            rest(2500),
            rest(100),
          ]);
          expect([how, first.flat()]).toEqual([how, [named(to)]]);
          expect([how, first[0], first[3]]).toEqual([how, [], []]);
          // The next flow opened none.
          const next = await run([{ action: 'goto', url: named('/landing') }, rest(500)]);
          expect([how, next.flat()]).toEqual([how, []]);
        });
      }
    });

    it('goes back to the flow’s page from a tab whose site answers late, between two that answered (F533)', async () => {
      for (const seed of [SEEDS.first, SEEDS.other]) {
        await site.reset();
        const run = await withContext('late-tab', (context) =>
          flow(context, {
            behavior: { seed, typos: false },
            timeout_ms: 150_000,
            actions: [
              { action: 'goto', url: named('/late-tab') },
              { action: 'type', selector: '#name', text: 'ada' },
              { action: 'click', selector: '#terms' },
              { action: 'click', selector: '#privacy' },
              { action: 'type', selector: '#street', text: 'lane' },
              { action: 'click', selector: '#shipping' },
              { action: 'type', selector: '#q', text: 'leave it with the neighbour' },
              { action: 'click', selector: '#name' },
            ],
          }),
        );
        measured('steps beside a tab that answers late', {
          steps: run.steps.map((step) => [step.action, step.duration_ms, step.error]),
        });
        expect(run.steps.map((step) => step.error)).toEqual(Array(8).fill(null));
        const keys = (await site.reports())
          .filter((report) => report['who'] === 'opener' && report['type'] === 'keydown')
          .sort(asTold)
          .map((report) => report['key'])
          .join('');
        expect(keys).toBe('adalaneleave it with the neighbour');
      }
    }, 300_000);

    it.each([
      ['with a field, as the persona types', 'keys=10&focus', 0, true],
      ['with a field, before it types', 'ms=2500&focus', 4500, true],
      ['with none, as it types', 'keys=10', 0, false],
    ] as const)(
      'types on in the flow’s page where a tab behind it is answered late: %s (F668)',
      async (which, late, waits, takes) => {
        const text = 'leave the parcel with the neighbour on the second floor';
        await site.reset();
        const run = await withContext(`taken-${which.replace(/\W/g, '-')}`, (context) =>
          flow(context, {
            behavior: { seed: SEEDS.first, typos: false },
            timeout_ms: 150_000,
            actions: [
              { action: 'goto', url: named(`/late-tab?late=${encodeURIComponent(late)}`) },
              { action: 'type', selector: '#name', text: 'ada' },
              { action: 'click', selector: '#terms' },
              { action: 'click', selector: '#privacy' },
              { action: 'type', selector: '#street', text: 'lane' },
              { action: 'click', selector: '#shipping' },
              rest(waits),
              { action: 'type', selector: '#q', text, timeout_ms: 60_000 },
              rest(2500),
              { action: 'click', selector: '#name' },
            ],
          }),
        );
        await nap(300);
        const told = (await site.reports())
          .filter((report) => ['opener', 'told'].includes(String(report['who'])))
          .sort(asTold);
        // From the way back from that tab to the last click.
        const end = told.findLastIndex((report) => report['type'] === 'mousedown');
        const back = told.findLastIndex(
          (report, index) => index < end && report['type'] === 'visibilitychange',
        );
        const since = told.slice(back + 1, end);
        const heard = since.filter((report) => report['at'] === 'window');
        const [, left, again] = heard;
        const between =
          left === undefined || again === undefined
            ? []
            : since.slice(since.indexOf(left), since.indexOf(again));
        const away = Number(again?.['when']) - Number(left?.['when']);
        const typed = (reports: Record<string, unknown>[]) =>
          reports.filter((report) => report['type'] === 'keydown').length;
        const after = again === undefined ? 0 : typed(since.slice(since.indexOf(again)));
        // Up to the last click: the tab may be hidden once more as the flow ends.
        const shown = told
          .slice(0, end)
          .filter((report) => report['type'] === 'visibilitychange').length;
        measured('a tab that is answered late behind the page', {
          which,
          steps: run.steps.map((step) => [step.action, step.duration_ms, step.error]),
          heard: heard.map((report) => report['type']),
          away,
          // The keys that went out before the hand noticed, and those of the text after that.
          keys: typed(between),
          after,
          shown,
        });
        expect(run.steps.map((step) => step.error)).toEqual(Array(10).fill(null));
        const keys = (reports: Record<string, unknown>[], who: string) =>
          reports
            .filter((report) => report['who'] === who && report['type'] === 'keydown')
            .map((report) => report['key'])
            .join('');
        expect(keys(told, 'opener')).toBe(`adalane${text}`);
        expect(keys(await site.reports(), 'opened')).toBe('');
        // Chrome's page hears nothing of a tab.
        if (subject.name === 'firefox') {
          expect(heard.map((report) => report['type'])).toEqual(
            takes ? ['focus', 'blur', 'focus'] : ['focus'],
          );
          // Hidden and shown again for each of the three tabs as it opened, and for nothing since.
          expect(shown).toBe(6);
          if (takes) {
            expect(away).toBeGreaterThanOrEqual(450);
            // It is back in the middle of the text, or before it, and not only for the click after it.
            expect(after).toBeGreaterThan(0);
          }
        }
      },
      200_000,
    );

    it('goes back to the flow’s page after a moment, and clicks and types there (F280)', async () => {
      const [shortest, longest] = HUMAN_BOUNDS.emptyTabMs;
      for (const how of ['window', 'noopener', 'link']) {
        await withContext(`empty-${how}`, async (context) => {
          const run = await typesOn(context, opens(how, '/held'));
          expect([how, run]).toEqual([how, expect.objectContaining({ ...all, tabs: [] })]);
          expect(run.away).toBeGreaterThanOrEqual(shortest - 100);
          expect(run.away).toBeLessThan(longest + 200);
        });
      }
    });

    it('fills a form again as the first time, though the browser could offer what was typed before (F512)', async () => {
      await withContext('entries', async (context) => {
        // The second name begins the first: a list of entries would show it.
        for (const [who, count] of [
          ['rowan.work', '11'],
          ['rowan', '12500'],
          ['rowan.w', '7'],
        ] as const) {
          await site.reset();
          await flowOf(context, [
            { action: 'goto', url: named('/entries') },
            { action: 'type', selector: '#who', text: who },
            { action: 'type', selector: '#count', text: count },
            { action: 'click', selector: '#send' },
            rest(1000),
          ]);
          const sent = (await site.reports()).filter((report) => report['page'] === 'entries');
          expect(sent.map((report) => [report['who'], report['count']])).toEqual([[who, count]]);
        }
      });
    });

    it('opens a window as large as its page asks for, and lets the page move it (F506)', async () => {
      await withContext('sized-and-moved', async (context) => {
        const looking = async () => {
          const display = await displayOf(context);
          try {
            await vi.waitFor(
              async () => {
                const shown = await Promise.all(
                  (await windowsOn(display)).map((window) => display.windowState(window)),
                );
                const moved = shown.find(({ x, y }) => x === 300 && y === 200);
                expect(moved, JSON.stringify(shown)).toMatchObject({ width: 500 });
                // The page's 400 rows, and the browser's own above them.
                expect(moved?.height).toBeGreaterThan(400);
                expect(moved?.height).toBeLessThan(500);
              },
              { timeout: 20_000, interval: 100 },
            );
          } finally {
            display.close();
            await tell(context);
          }
        };
        await Promise.all([
          flowOf(context, [
            { action: 'goto', url: named(opens('moved', '/landing')) },
            press,
            awaited(),
          ]),
          looking(),
        ]);
      });
    });

    it('goes back to the flow’s page from a window of its own size, and types there (F281)', async () => {
      // Such a window opens at the screen's corner, above the page where the
      // field is. Firefox with no window manager put the page in front of it
      // again but left the window above, which took the click and the keys
      // while every step said `ok`; the context raises the page's window as
      // a window manager does.
      for (const how of ['sized', 'sized-noopener']) {
        for (const to of ['/held', '/held?ms=300']) {
          await withContext(`empty-${how}`, async (context) => {
            const run = await typesOn(context, opens(how, to));
            expect([how, to, run.errors, run.keys]).toEqual([how, to, all.errors, all.keys]);
          });
        }
      }
    });

    /** What the page was told of its focus and of being shown, in order. */
    const focusTold = async (more: readonly string[] = []) =>
      (await site.reports())
        .filter(
          (report) =>
            report['page'] === 'opener' &&
            report['who'] === 'seen' &&
            ['blur', 'focus', 'visibilitychange', ...more].includes(String(report['type'])),
        )
        .sort((one, other) => Number(one['at']) - Number(other['at']))
        .map((report) =>
          report['type'] === 'visibilitychange'
            ? String(report['visible'])
            : `${String(report['type'])}@${String(report['target'])}`,
        );
    /** The keys the flow's page was told go down, in order. */
    const keysTold = async () =>
      (await site.reports())
        .filter((report) => report['type'] === 'keydown' && report['who'] === 'opener')
        .sort(asTold)
        .map((report) => report['key'])
        .join('');

    /** What a page is told of its focus as it loads: in Firefox that it has it (a stock one too). */
    const loaded = subject.name === 'firefox' ? ['focus@#document', 'focus@window'] : [];

    it('tells the page once that a window or a tab took its focus, and once that it has it again (F282)', async () => {
      // A stock Firefox 156 that nothing drives, under a window manager, says
      // exactly this of a window of its own size a person goes back from and
      // of one that closes itself (measured), and of a tab too, with a
      // `visibilitychange` each way where it was in front for long enough.
      // Chrome's page is told of none: its driver has it believe that it
      // keeps the focus (§10.5).
      const both = ['#document', 'BUTTON', 'window'];
      const told =
        subject.name === 'firefox'
          ? [both.map((target) => `blur@${target}`), both.map((target) => `focus@${target}`)]
          : [[], []];
      for (const [how, to, human] of [
        ['sized', '/landing', true],
        ['sized', '/landing', false],
        ['sized', '/held', true],
        ['sized-noopener', '/held?ms=300', true],
        // Behind the page again by then, and at once, as the persona goes back.
        ['sized', '/closes?ms=900', true],
        ['sized', '/closes?ms=0', true],
        ['window', '/landing', true],
        ['window', '/held', true],
        ['window', '/closes?ms=0', true],
      ] as const) {
        await withContext(`told-once-${how}`, async (context) => {
          await site.reset();
          await flowOf(context, [
            { action: 'goto', url: named(opens(how, to)) },
            { action: 'click', selector: '#open', human },
            rest(2500),
          ]);
          // The window is closed with the flow: that tells the page nothing more.
          await nap(300);
          expect(await asked(to)).toBeGreaterThanOrEqual(1);
          const heard = await focusTold();
          measured('what a page is told of a window it opened', { how, to, human, told: heard });
          const all = heard.filter((event) => event.includes('@'));
          // Hidden and shown again behind a tab, or neither; never behind a window.
          const shown = heard.filter((event) => !event.includes('@'));
          if (how !== 'window' || shown.length > 0) {
            expect([how, to, shown]).toEqual([
              how,
              to,
              how === 'window' ? ['hidden', 'visible'] : [],
            ]);
          }
          // The three of each come at one time, in no order that counts.
          const pressed = all.indexOf('focus@BUTTON');
          const back = pressed + 1 + (told[0]?.length ?? 0);
          expect({
            how,
            to,
            human,
            loaded: all.slice(0, pressed).sort(),
            went: all.slice(pressed + 1, back).sort(),
            came: all.slice(back).sort(),
          }).toEqual({
            how,
            to,
            human,
            loaded,
            went: told[0],
            came: told[1],
          });
        });
      }
    });

    it.runIf(subject.name === 'firefox')(
      'gives any window that opens on the display the focus, and has it back as that one goes (F282)',
      async () => {
        // A window that is not the browser's, so that nothing but the
        // engine's watch of the display can give it the focus: what a page
        // hears of a window of the browser's that closes as it loads rests
        // on it, and would come in most runs without it too.
        await withContext('told-foreign', async (context) => {
          await site.reset();
          await flowOf(context, [
            { action: 'goto', url: named(opens('window', '/landing')) },
            { action: 'click', selector: '#q' },
          ]);
          const { display } = (context as unknown as { parts: { display: string } }).parts;
          const other = await X11Connection.connect(display);
          try {
            const had = await other.inputFocus();
            const before = (await focusTold()).length;
            const window = other.newResourceId();
            const body = Buffer.alloc(28);
            body.writeUInt32LE(window, 0);
            body.writeUInt32LE(other.setup.root, 4);
            body.writeUInt16LE(200, 12);
            body.writeUInt16LE(100, 14);
            // Class InputOutput (1).
            body.writeUInt16LE(1, 18);
            other.send(OPCODE.createWindow, 0, body);
            const id = Buffer.alloc(4);
            id.writeUInt32LE(window, 0);
            // MapWindow (8), then DestroyWindow (4).
            other.send(8, 0, id);
            await vi.waitFor(async () => {
              expect(await other.inputFocus()).toBe(window);
            }, 5000);
            await nap(300);
            other.send(4, 0, id);
            await vi.waitFor(async () => {
              expect(await other.inputFocus()).toBe(had);
            }, 5000);
            await nap(500);
            const heard = (await focusTold()).slice(before);
            const fields = ['#document', 'INPUT', 'window'];
            expect([heard.slice(0, 3).sort(), heard.slice(3).sort()]).toEqual([
              fields.map((target) => `blur@${target}`),
              fields.map((target) => `focus@${target}`),
            ]);
          } finally {
            other.close();
          }
        });
      },
    );

    it.runIf(subject.name === 'firefox')(
      'goes on typing, each letter once, after a window that is made and never shown (F282)',
      async () => {
        await withContext('never-shown', async (context) => {
          await site.reset();
          const text = 'Hello THERE you';
          const events: FlowEvent[] = [];
          const { parts, page } = context as unknown as {
            parts: { display: string };
            page: { evaluate(script: string): Promise<unknown> };
          };
          const other = await X11Connection.connect(parts.display);
          try {
            const typing = context.flow(
              {
                capture: NO_CAPTURE,
                timeout_ms: 60_000,
                behavior: { seed: SEEDS.first },
                actions: [
                  { action: 'goto', url: named('/fills?after=600000') },
                  { action: 'type', selector: '#q', text },
                ],
              },
              env,
              (event) => events.push(event),
            );
            const told = async () =>
              (await site.reports()).filter((report) => report['type'] === 'value').sort(asTold);
            await vi.waitFor(
              async () => {
                expect((await told()).length).toBeGreaterThanOrEqual(3);
              },
              { timeout: 30_000, interval: 20 },
            );
            const focus = async () =>
              (await site.reports())
                .filter((report) => report['type'] === 'window')
                .map((report) => report['told']);
            const before = await focus();
            const body = Buffer.alloc(28);
            body.writeUInt32LE(other.newResourceId(), 0);
            body.writeUInt32LE(other.setup.root, 4);
            body.writeUInt16LE(200, 12);
            body.writeUInt16LE(100, 14);
            // Class InputOutput (1). It is never mapped.
            body.writeUInt16LE(1, 18);
            other.send(OPCODE.createWindow, 0, body);
            await typing;
            const step = events.filter((event) => event.type === 'step').at(-1);
            const field = await page.evaluate("document.querySelector('#q').value");
            // The page was in front all along, and is told of nothing.
            expect(await focus()).toEqual(before);
            await vi.waitFor(async () => {
              expect((await told()).at(-1)?.['value']).toBe(text);
            }, 3000);
            const at = (await told()).map((report) => Number(report['at']));
            const pause = Math.max(...at.slice(1).map((time, nth) => time - (at[nth] ?? time)));
            measured('a window made and never shown', { error: step?.error, field, pause });
            expect([step?.error, field]).toEqual([null, text]);
            // One pause of the 2 s such a window is waited for, and the way back.
            expect(pause).toBeGreaterThan(1500);
            expect(pause).toBeLessThan(5000);
          } finally {
            other.close();
          }
        });
      },
    );

    it.runIf(subject.name === 'firefox')(
      'goes back to the page from the dialog of a colour, which had the focus (F282)',
      async () => {
        // A stock Firefox 156 under a window manager gives a dialog the
        // focus, and the page has it again with a person's click on it
        // (measured).
        await withContext('told-dialog-color', async (context) => {
          await site.reset();
          const began = Date.now();
          await flowUntilShown(context, { clicks: 1, windows: 2 }, [
            { action: 'goto', url: secure('/chooses?what=color') },
            { action: 'click', selector: '#open' },
            awaited(),
            rest(500),
            { action: 'click', selector: '#q' },
            { action: 'type', selector: '#q', text: 'hello' },
            rest(300),
          ]);
          const took = Date.now() - began;
          const told = await focusTold();
          const keys = await keysTold();
          measured('what a page is told of a dialog of the browser', { told, keys, took });
          expect(told.filter((event) => event.endsWith('@window'))).toEqual([
            'focus@window',
            'blur@window',
            'focus@window',
          ]);
          expect(keys).toBe('hello');
        });
      },
    );

    it.runIf(subject.name === 'firefox')(
      'closes a file to choose as a person does, and goes on in the page (F292)',
      async () => {
        // With Escape in a Firefox nothing drives the page hears `cancel`
        // while it still has no focus, then `focus`, and no key pressed
        // (measured). Alone, beside a tab or a window of the page's, and
        // where the page goes on to another document meanwhile.
        for (const first of ['none', 'tab', 'window', 'leaves']) {
          await withContext(`closes-dialog-${first}`, async (context) => {
            await site.reset();
            const beside = first === 'tab' || first === 'window';
            // `flowOf` has every step succeed.
            await flowOf(context, [
              {
                action: 'goto',
                url: secure(`/chooses?what=file${first === 'leaves' ? '&leaves' : ''}`),
              },
              ...(beside ? [{ action: 'click', selector: `#${first}` } as const, rest(1500)] : []),
              { action: 'click', selector: '#open' },
              { action: 'click', selector: '#q' },
              { action: 'type', selector: '#q', text: 'hello' },
              rest(300),
            ]);
            const told = (await focusTold(['cancel'])).filter((event) => !/@[A-Z#]/.test(event));
            const keys = await keysTold();
            const times = (await site.reports()).filter((report) => report['who'] === 'seen');
            const closed = Number(times.find((report) => report['type'] === 'cancel')?.['at']);
            const lost = times
              .filter((report) => report['type'] === 'blur' && report['target'] === 'window')
              .map((report) => Number(report['at']))
              .filter((at) => at < closed)
              .sort((one, other) => other - one)[0];
            const look = lost === undefined ? null : closed - lost;
            measured('a file to choose, closed', { first, told, keys, look });
            expect([first, keys]).toEqual([first, 'hello']);
            if (first === 'leaves') {
              // The page that opened it is gone: the next one has the focus as it goes.
              expect(told.at(-1)).toBe('focus@window');
              return;
            }
            const pair = beside ? ['blur@window', 'focus@window'] : [];
            expect([first, told]).toEqual([
              first,
              ['focus@window', ...pair, 'blur@window', 'cancel@chosen', 'focus@window'],
            ]);
            expect(look).toBeGreaterThan(500);
            expect(look).toBeLessThan(10_000);
          });
        }
      },
    );

    it.runIf(subject.name === 'chromium')(
      'goes on after a page opened the browser’s file window',
      async () => {
        for (const first of ['none', 'leaves']) {
          await withContext(`goes-on-${first}`, async (context) => {
            await site.reset();
            await flowOf(context, [
              {
                action: 'goto',
                url: secure(`/chooses?what=file${first === 'leaves' ? '&leaves' : ''}`),
              },
              { action: 'click', selector: '#open' },
              rest(1500),
              { action: 'click', selector: '#q' },
              { action: 'type', selector: '#q', text: 'hello' },
              rest(300),
            ]);
            const seen = (await site.reports()).filter((report) => report['type'] === 'cancel');
            const keys = await keysTold();
            measured('a file to choose, closed', { first, keys, cancelled: seen.length });
            expect([first, keys]).toEqual([first, 'hello']);
            if (first === 'none') {
              expect(seen).toHaveLength(1);
            }
          });
        }
      },
    );

    it.runIf(subject.name === 'firefox')(
      'closes a file to choose and the message of a file that broke off with one key each (F292, F390)',
      async () => {
        for (const [what, asks, later] of [
          // The file only pauses: there is no message.
          ['pauses', '/download?pauses=9000&beside', 0],
          // The message comes behind the open window.
          ['breaks', '/download?breaks=1200&beside', 0],
          // Firefox opens no such window while the message is there: the
          // page hears `cancel` at once (measured).
          ['broke', '/download?breaks=300&beside', 1300],
        ] as const) {
          await withContext(`dialog-and-message-${what}`, async (context) => {
            await site.reset();
            // What each Escape was pressed at.
            const closed: string[] = [];
            const inside = context as unknown as {
              openInput: () => Promise<InputDevice>;
              covered: () => Promise<boolean>;
              parts: { windows: { held: boolean } };
            };
            const openInput = inside.openInput.bind(context);
            inside.openInput = async () => {
              const device = await openInput();
              const keyDown = device.keyDown.bind(device);
              device.keyDown = async (key, covered) => {
                if (key === 'Escape') {
                  closed.push(
                    inside.parts.windows.held
                      ? 'window'
                      : (await inside.covered())
                        ? 'message'
                        : 'page',
                  );
                }
                await keyDown(key, covered);
              };
              return device;
            };
            await flowOf(context, [
              {
                action: 'goto',
                url: secure(`/chooses?what=file&later=${later}&file=${encodeURIComponent(asks)}`),
              },
              { action: 'click', selector: '#open' },
              rest(1500),
              { action: 'click', selector: '#q' },
              { action: 'type', selector: '#q', text: 'hello' },
              rest(300),
            ]);
            const told = (await focusTold(['cancel'])).filter((event) => !/@[A-Z#]/.test(event));
            measured('a file to choose beside a file that stands still', { what, told, closed });
            // On a slow machine the one may come before the other or not.
            expect(
              [
                ['window'],
                ...(what === 'pauses'
                  ? []
                  : [['window', 'message'], ['message', 'window'], ['message']]),
              ],
              what,
            ).toContainEqual(closed);
            expect([what, closed.includes('message')]).toEqual([what, what !== 'pauses']);
            expect([what, told.filter((event) => event === 'cancel@chosen').length]).toEqual([
              what,
              1,
            ]);
            // The page heard neither key go down.
            expect([what, await keysTold()]).toEqual([what, 'hello']);
          });
        }
      },
    );

    it.runIf(subject.name === 'firefox')(
      'closes the message of a file that broke off in a visit, as in a flow (F477)',
      async () => {
        const plain: BehaviorOptions = {
          seed: SEEDS.first,
          scroll_depth: 0.1,
          patience_ms: 40_000,
          dwell: 'fixed',
          wander: false,
        };
        const breaks = encodeURIComponent('/download?breaks=300');
        const page = (kind: string, run: string, ends: string) =>
          secure(`/consent/${kind}?turns&tells&run=${run}&${ends}=${breaks}`);
        const told = async (run: string) =>
          (await site.reports()).filter(
            (report) => report['page'] === 'consent' && report['run'] === run,
          );
        const left = (context: EngineContext) =>
          (context as unknown as { covered(): Promise<boolean> }).covered();
        const heard: Record<string, unknown[]> = {};
        // The answer to a consent dialog has the file saved; the page itself
        // does, before the persona looks at it, while its hand still waits to
        // come over it, as late as it ever does, or as it reads.
        const { late } = comings();
        for (const [how, kind, ends, extra_ms] of [
          ['answer', 'text', 'leaves', 0],
          ['before', 'text', 'saves', 1500],
          ['waits', 'none', 'saves', 0],
          ['reads', 'none', 'on=wheel&saves', 0],
        ] as const) {
          await withContext(`visit-message-${how}`, async (context) => {
            await site.reset();
            const next = page(kind, how, ends);
            const result = await go(context, next, {
              dwell_ms: 600,
              wait: { until: 'load', extra_ms },
              behavior:
                kind === 'none'
                  ? { ...plain, ...(how === 'waits' ? { seed: late } : {}) }
                  : { ...plain, consent: { ...SHIPPED_CONSENT, answer: 'reject' } },
            });
            const reports = await told(how);
            const stays = await left(context);
            measured('a visit whose page saves a file that breaks off', {
              how,
              stays,
              reports,
              behavior: result.behavior,
            });
            const which = JSON.stringify([how, stays, result.error, result.behavior]);
            expect(result, which).toMatchObject({ error: null, final_url: next });
            expect(stays, which).toBe(false);
            if (kind !== 'none') {
              expect(result.behavior?.consent?.outcome, which).toBe('answered');
            }
            const turned = reports.filter((report) => 'turned' in report);
            expect(turned, which).toHaveLength(1);
            // The mouse came over the page, not over the message, and before the wheel turned.
            expect(turned[0]?.['moves'], which).toBeGreaterThan(5);
            // Behind the message the page does not scroll.
            expect(result.behavior?.scroll_ended_by, which).toBe('depth');
            heard[how] = reports.flatMap((report) => ('heard' in report ? [report['heard']] : []));
          });
        }
        await withContext('visit-message-flow', async (context) => {
          await site.reset();
          await flowOf(context, [
            { action: 'goto', url: page('none', 'flow', 'saves') },
            rest(1500),
            { action: 'hover', selector: 'h1' },
            rest(300),
          ]);
          heard['flow'] = (await told('flow')).flatMap((report) =>
            'heard' in report ? [report['heard']] : [],
          );
        });
        measured('what a page hears of the message of a file that broke off', heard);
        expect(heard['waits']?.toSorted()).toEqual(heard['flow']?.toSorted());
        // It has its focus back, and hears the key let go and none go down.
        const times = (what: string) =>
          heard['waits']?.filter((one) => String(one).startsWith(what)).length;
        expect([times('blur@window'), times('focus@window')]).toEqual([1, 2]);
        expect([times('keyup@'), times('keydown@')]).toEqual([1, 0]);
      },
    );

    it.runIf(subject.name === 'firefox')(
      'closes a file to choose that the click of a visit opened, as in a flow (F443)',
      async () => {
        const plain: BehaviorOptions = {
          seed: SEEDS.first,
          scroll_depth: 0.35,
          patience_ms: 20_000,
          dwell: 'fixed',
          wander: false,
        };
        const behavior: BehaviorOptions = {
          ...plain,
          consent: { ...SHIPPED_CONSENT, answer: 'reject' },
        };
        const visit = { tab: 'reading', dwell_ms: 600, behavior };
        const chooses = (run: string, on: string) =>
          secure(`/chooses?what=file&run=${run}&on=${encodeURIComponent(on)}`);
        // The link of the page a visit before it left open; and an answer to
        // a consent dialog that opens the window itself.
        for (const how of ['open', 'answer']) {
          await withContext(`visit-dialog-${how}`, async (context) => {
            await site.reset();
            const picks = how === 'answer' ? '&picks' : '';
            const next = secure(`/consent/text?turns&run=${how}${picks}`);
            const from = chooses(how, next);
            if (how === 'open') {
              await go(context, from, { tab: 'reading' });
            }
            const result = await go(context, next, {
              ...visit,
              behavior: {
                ...behavior,
                ...(how === 'answer' ? {} : { entry: { from_url: from, max_backs: 0 } }),
              },
            });
            const reports = (await site.reports()).filter(
              (report) => report['page'] === 'consent' && report['run'] === how,
            );
            const left = (context as unknown as { dialog: { open(): boolean } }).dialog.open();
            measured('a visit that opened a file to choose', {
              how,
              left,
              reports,
              behavior: result.behavior,
            });
            const which = JSON.stringify([how, left, result.error, result.behavior]);
            expect(result, which).toMatchObject({ error: null, final_url: next });
            expect(left, which).toBe(false);
            expect(result.behavior?.consent?.outcome, which).toBe('answered');
            expect(
              reports.filter((report) => 'clicked' in report),
              which,
            ).toHaveLength(1);
            // The wheel turns the page after it.
            expect(
              reports.filter((report) => 'turned' in report),
              which,
            ).toHaveLength(1);
          });
        }
        // The page the link leads to hears what it hears in a flow, and its
        // own link can be clicked by the visit after.
        const heard: Record<string, string[]> = {};
        for (const how of ['flow', 'visit']) {
          await withContext(`visit-dialog-told-${how}`, async (context) => {
            await site.reset();
            const second = chooses('second', secure('/landing'));
            const first = chooses('first', second);
            const told = async () =>
              (await site.reports())
                .filter((report) => report['who'] === 'seen' && report['run'] === 'second')
                .sort((one, other) => Number(one['at']) - Number(other['at']))
                .map((report) => `${String(report['type'])}@${String(report['target'])}`);
            if (how === 'flow') {
              await flowOf(context, [
                { action: 'goto', url: first },
                { action: 'click', selector: '#onward' },
                rest(600),
              ]);
              heard[how] = await told();
              return;
            }
            const by = (from: string) => ({
              ...visit,
              behavior: { ...plain, scroll_depth: 0, entry: { from_url: from, max_backs: 0 } },
            });
            await go(context, first, { tab: 'reading' });
            const one = await go(context, second, by(first));
            heard[how] = await told();
            const two = await go(context, secure('/landing'), by(second));
            const which = JSON.stringify([one.behavior, two.error, two.behavior]);
            expect(one.behavior?.entry?.outcome, which).toBe('arrived');
            expect(two.behavior?.entry?.outcome, which).toBe('arrived');
            expect(two.final_url, which).toBe(secure('/landing'));
          });
        }
        measured('what the next page hears of a file to choose', heard);
        // Two of the same millisecond may come in either order.
        expect(heard['visit']?.toSorted()).toEqual(heard['flow']?.toSorted());
      },
    );

    it.runIf(subject.name === 'firefox')(
      'types nothing into a window of the page’s that takes the focus behind a file to choose (F282, F292)',
      async () => {
        await withContext('dialog-and-taker', async (context) => {
          await site.reset();
          const flowing = flowOf(context, [
            { action: 'goto', url: secure('/chooses?what=file&to=/takes') },
            { action: 'click', selector: '#window' },
            rest(1500),
            { action: 'click', selector: '#open' },
            { action: 'click', selector: '#q' },
            { action: 'type', selector: '#q', text: 'hello' },
            rest(300),
          ]);
          // Firefox refuses the page's own `focus()` then (measured), so the
          // display gives the window the focus here, as a slow one takes it.
          const taking = (async () => {
            await windowsShown(context, 3);
            const display = await displayOf(context);
            try {
              const { windows } = (
                context as unknown as { parts: { windows: { current: number } } }
              ).parts;
              const popup = await Promise.all(
                (await windowsOn(display)).map(async (window) => ({
                  window,
                  ...(await display.windowState(window)),
                })),
              );
              const { window } =
                popup.find((entry) => entry.window !== windows.current && entry.width === 500) ??
                (() => {
                  throw new Error('the window of the page is not shown');
                })();
              display.setInputFocus(window);
              await display.sync();
              expect(await display.inputFocus()).toBe(window);
            } finally {
              display.close();
            }
          })();
          await Promise.all([flowing, taking]);
          const keys = (await site.reports()).filter((report) => report['type'] === 'keydown');
          measured('keys typed after a window took the focus behind a dialog', { keys });
          expect(keys.filter((report) => report['who'] === 'taker')).toEqual([]);
          expect(await keysTold()).toBe('hello');
        });
      },
    );

    it.runIf(subject.name === 'firefox')(
      'prints the page though a window opened at a size of its own just before (F282)',
      async () => {
        await withContext('print-behind', async (context) => {
          await site.reset();
          // The window is there as the print begins, and nothing but the
          // print puts the page in front of it, however slow the machine.
          const printing = context as unknown as {
            pdf: (...given: unknown[]) => Promise<unknown>;
          };
          const pdf = printing.pdf.bind(context);
          printing.pdf = async (...given) => {
            await windowsShown(context, 2);
            return pdf(...given);
          };
          const events: FlowEvent[] = [];
          await context.flow(
            {
              actions: [
                { action: 'goto', url: named(opens('sized', '/held', 1300)) },
                { action: 'click', selector: '#open' },
                rest(1000),
              ],
              capture: { ...NO_CAPTURE, pdf: {} },
              timeout_ms: 60_000,
            },
            env,
            (event) => events.push(event),
          );
          const final = events.find((event) => event.type === 'final');
          measured('a page printed behind a window', { final });
          expect(final).toMatchObject({ ok: true });
          expect(await asked('/held')).toBe(1);
          expect(final).toHaveProperty('result.pdf.path');
        });
      },
    );

    it('tells a page with no other window of nothing but the field it works in (F282)', async () => {
      // The driver puts the tab in front before every press, move and wheel
      // it makes itself, and the page has its focus given again with it: the
      // field must keep it, and the page must hear of none of it.
      await withContext('told-ordinary', async (context) => {
        await site.reset();
        await flowOf(context, [
          { action: 'goto', url: named(`${opens('window', '/landing')}&tall=1`) },
          { action: 'click', selector: '#q' },
          { action: 'type', selector: '#q', text: 'hello' },
          { action: 'click', selector: '#q', human: false },
          { action: 'hover', selector: '#onward', human: false },
          { action: 'scroll', depth: 0.5, human: false },
          { action: 'screenshot', options: { full_page: false, format: 'png' } },
          // A key alone, which goes to whatever has the focus.
          { action: 'press', key: 'z' },
          rest(300),
        ]);
        const told = await focusTold();
        const keys = (await site.reports())
          .filter((report) => report['type'] === 'keydown' && report['who'] === 'opener')
          .sort(asTold)
          .map((report) => String(report['key']))
          .filter((key) => key.length === 1)
          .join('');
        const into = (await site.reports())
          .filter((report) => report['type'] === 'keydown' && report['key'] === 'z')
          .map((report) => report['into']);
        measured('what a page with no other window is told', { told, keys, into });
        // The key alone went to the field, not to the page around it.
        expect(into).toEqual(['q']);
        expect([told.slice(0, -1).sort(), told.at(-1)]).toEqual([loaded, 'focus@INPUT']);
        expect(keys).toBe('helloz');
      });
    });

    it('stays away as long for the same seed (F280)', async () => {
      const away: number[] = [];
      for (const [nth, seed] of [SEEDS.first, SEEDS.first, 'c'.repeat(64)].entries()) {
        await withContext(`empty-seed-${String(nth)}`, async (context) => {
          const run = await typesOn(context, opens('noopener', '/held'), seed);
          expect(run).toMatchObject(all);
          away.push(run.away);
        });
      }
      const [first = 0, again = 0, other = 0] = away;
      expect(Math.abs(first - again)).toBeLessThan(100);
      expect(Math.abs(first - other)).toBeGreaterThan(100);
    });

    /** Has the open page open one more tab, as with a press of its own: a browser opens one for each. */
    const opensAnother = (context: EngineContext, nth: number) =>
      subject.opensAnother(context, named(`/held?nth=${String(nth)}`));

    it('looks once at several such tabs (F280)', async () => {
      await withContext('empty-several', async (context) => {
        await site.reset();
        const front = vi.spyOn(context as unknown as Fronts, 'front');
        const page = named(opens('noopener', '/held'));
        const flow = flowOf(context, [
          { action: 'goto', url: page },
          press,
          { action: 'type', selector: '#q', text: 'hello' },
        ]);
        await vi.waitFor(async () => {
          expect(await tabsOf(context)).toHaveLength(2);
        }, 10_000);
        await opensAnother(context, 1);
        await opensAnother(context, 2);
        expect(await tabsOf(context)).toHaveLength(4);
        await flow;
        expect(front.mock.calls.length).toEqual(once);
        expect(front).toHaveBeenCalled();
        front.mockRestore();
        const keys = (await site.reports())
          .filter((report) => report['type'] === 'keydown')
          .sort(asTold);
        expect(keys.map((report) => report['key']).join('')).toBe('hello');
        expect(await tabsOf(context)).toEqual([page]);
      });
    });

    it('stays as long at a tab that shows its page, and reports it (F533)', async () => {
      await withContext('tab-answers', async (context) => {
        const empty = await typesOn(context, opens('noopener', '/held'));
        expect(empty).toMatchObject(all);
        for (const [how, to] of [
          ['noopener', '/held?ms=300'],
          ['noopener', '/held?ms=0'],
          ['window', '/held?ms=0'],
          ['sized', '/held?ms=0'],
        ] as const) {
          const run = await typesOn(context, opens(how, to));
          measured('a look at a tab that shows its page', { how, to, away: run.away });
          // A window's own page may take the focus once more as the persona is back (F282).
          const fronts: unknown = how === 'sized' ? expect.any(Number) : once;
          expect([how, to, run]).toEqual([
            how,
            to,
            expect.objectContaining({ ...all, fronts, tabs: [named(to)] }),
          ]);
          // The same seed gives the same moment, whatever the tab shows.
          expect(Math.abs(run.away - empty.away)).toBeLessThan(150);
        }
      });
    });

    /** Types a text into the field of a page of `/opens`, and says what came of it. */
    const typesInto = async (context: EngineContext, page: string, text: string) => {
      await site.reset();
      const events: FlowEvent[] = [];
      await context.flow(
        {
          capture: NO_CAPTURE,
          timeout_ms: 60_000,
          behavior: { seed: SEEDS.first },
          actions: [
            { action: 'goto', url: named(page) },
            { action: 'type', selector: '#q', text },
          ],
        },
        env,
        (event) => events.push(event),
      );
      const typed = async () =>
        (await site.reports())
          .filter((report) => report['who'] === 'opener' && report['type'] === 'keydown')
          .sort(asTold)
          .map((report) => String(report['key']));
      const steps = events.filter((event) => event.type === 'step');
      const error = steps.at(-1)?.error ?? null;
      // The last reports may still be on their way as the flow ends.
      await vi
        .waitFor(async () => {
          expect((await typed()).length).toBeGreaterThanOrEqual(error === null ? text.length : 1);
        }, 3000)
        .catch(() => undefined);
      const { page: shown } = context as unknown as {
        page: { evaluate(script: string): Promise<string> };
      };
      const field = await shown.evaluate("document.querySelector('#q').value");
      return { steps: steps.length, error, keys: await typed(), field };
    };
    const inFront = 'something came in front of the page as the text was typed';

    it('types every key though the first one opens a tab or a window (F280, F282)', async () => {
      const text = 'hello there';
      for (const [how, to] of [
        ['noopener', '/held'],
        ['sized', '/held'],
        ['sized', '/landing'],
      ] as const) {
        await withContext(`empty-key-${how}`, async (context) => {
          const run = await typesInto(context, `${opens(how, to)}&on=key`, text);
          // Chrome itself mostly takes the letter of a key whose own `keydown` opens a window:
          // the page heard the key, so it is not pressed again, and the step says so (F357).
          if (subject.name === 'chromium' && how !== 'noopener' && run.error !== null) {
            expect([how, to, run]).toEqual([
              how,
              to,
              {
                steps: 2,
                error: expect.stringContaining(inFront) as string,
                keys: ['h'],
                field: '',
              },
            ]);
            return;
          }
          expect([how, to, run]).toEqual([
            how,
            to,
            { steps: 2, error: null, keys: Array.from(text), field: text },
          ]);
        });
      }
    });

    it.runIf(subject.name === 'chromium')(
      'types a text whole, each key once, or fails, as a tab or a window opens in its middle (F357, F372)',
      async () => {
        await withContext('opens-midway', async (context) => {
          const { pageSession } = context as unknown as {
            pageSession: { profile: MotorProfile; input: { device: InputDevice } };
          };
          const quick = motorProfile(SEEDS.first);
          const interval = HUMAN_BOUNDS.keyIntervalMedian[0];
          pageSession.profile = {
            ...quick,
            typing: { ...quick.typing, interval, hold: HUMAN_BOUNDS.keyHold[0] },
          };
          const ends = { whole: 0, fails: 0 };
          for (let nth = 0; nth < 12; nth += 1) {
            const accent = nth % 4 === 3;
            const text = accent ? 'a\u00e9bcd' : 'abcdefgh';
            const after = Math.round((1 + (nth % 3)) * interval - ((nth * 11) % 40));
            const how = nth % 2 === 0 ? 'noopener' : 'sized';
            const run = await typesInto(context, `${opens(how, '/landing', after)}&on=key`, text);
            measured('a text typed as a tab or a window opens', { how, after, text, ...run });
            const letters = run.keys.filter((key) => key !== 'Process');
            expect([after, new Set(letters).size]).toEqual([after, letters.length]);
            if (run.error === null) {
              expect([how, after, run.field]).toEqual([how, after, text]);
              ends.whole += 1;
              continue;
            }
            // An ordinary field leaves it in doubt only for an accent, or where the page heard a
            // key whose letter was lost (one loss in a hundred).
            const why = accent ? inFront : `${inFront}: the page heard a key`;
            expect([how, after, run.error]).toEqual([how, after, expect.stringContaining(why)]);
            ends.fails += 1;
          }
          expect(ends.whole).toBeGreaterThan(ends.fails);
          // Nothing opens: no page fails a text for what it does with its keys.
          for (const does of ['swallows', 'takes']) {
            const events: FlowEvent[] = [];
            await context.flow(
              {
                capture: NO_CAPTURE,
                timeout_ms: 60_000,
                behavior: { seed: SEEDS.first },
                actions: [
                  { action: 'goto', url: named(`/fills?after=600000&does=${does}`) },
                  { action: 'type', selector: '#q', text: 'ab' },
                  { action: 'type', selector: '#q', text: 'c' },
                ],
              },
              env,
              (event) => events.push(event),
            );
            const steps = events.filter((event) => event.type === 'step');
            expect([does, steps.map((step) => step.error)]).toEqual([does, [null, null, null]]);
          }
        });
      },
    );

    it('types a key again that was lost as a tab or a window opened, be it gone at once (F357, F382)', async () => {
      await withContext('lost-key', async (context) => {
        // A flow has a page of its own.
        const inside = context as unknown as {
          page: { evaluate(script: string): Promise<unknown> };
        };
        const { pageSession } = context as unknown as {
          pageSession: { profile: MotorProfile; input: { device: InputDevice } };
        };
        const quick = motorProfile(SEEDS.first);
        const interval = HUMAN_BOUNDS.keyIntervalMedian[0];
        pageSession.profile = { ...quick, typing: { ...quick.typing, interval } };
        // The first text opens the input device.
        await typesInto(context, opens('noopener', '/landing'), 'a');
        const letters = Array.from('abcdefgh');
        for (const [to, features] of [
          ['/landing', 'noopener'],
          ['/landing', 'width=500,height=400'],
          // Such a tab may be gone before the persona looks up from that key.
          ['/closes?ms=0', 'noopener'],
          ['/closes?ms=0', ''],
        ] as const) {
          const pressed: string[] = [];
          const { device } = pageSession.input;
          const send = device.keyDown.bind(device);
          // The first `c` goes nowhere, and the page opens something just then.
          const spy = vi.spyOn(device, 'keyDown').mockImplementation(async (key, covered) => {
            pressed.push(key);
            if (key !== 'c' || pressed.indexOf('c') !== pressed.length - 1) {
              await send(key, covered);
              return;
            }
            await inside.page.evaluate(`void window.open('${to}', '_blank', '${features}')`);
            if (to !== '/landing') {
              await vi.waitFor(async () => {
                expect(await asked(to)).toBe(1);
              }, 5000);
              await nap(400);
            }
          });
          const run = await typesInto(context, opens('noopener', '/landing'), letters.join(''));
          spy.mockRestore();
          expect([to, features, run]).toEqual([
            to,
            features,
            { steps: 2, error: null, keys: letters, field: letters.join('') },
          ]);
          expect(pressed.filter((key) => key === 'c')).toHaveLength(2);
        }
      });
    });

    it.runIf(subject.name === 'firefox')(
      'types no key into a window its driver tells of late (F282)',
      async () => {
        // The display gives a window that opens the keys at once; the driver tells of it only
        // when it can, on a slow machine long after. Opened at the text's first key, or by the
        // page's clock in the middle of the text, by a hand as quick as any persona's: a key the
        // browser had not read yet as it began to build the window is typed again.
        const got: unknown[] = [];
        const wanted: unknown[] = [];
        for (const [to, after, text] of [
          ['/held', 0, 'hello there'],
          ['/takes', 0, 'hello there'],
          ['/landing', 0, 'HELLO there'],
          ['/closes?ms=0', 0, 'hello there'],
          ['/takes', 250, 'Hello THERE you'],
          ['/takes', 300, 'hello there you'],
          ['/closes?ms=0', 250, 'hello there you'],
        ] as const) {
          await withContext(`late-${String(after)}`, async (context) => {
            await site.reset();
            const { pageSession } = context as unknown as {
              pageSession: { tabOpened(pending: boolean): void; profile: MotorProfile };
            };
            const quick = motorProfile(SEEDS.first);
            pageSession.profile = {
              ...quick,
              typing: {
                ...quick.typing,
                interval: HUMAN_BOUNDS.keyIntervalMedian[0],
                hold: HUMAN_BOUNDS.keyHold[0],
              },
            };
            const told = pageSession.tabOpened.bind(pageSession);
            const late = vi.spyOn(pageSession, 'tabOpened').mockImplementation((pending) => {
              setTimeout(() => {
                told(pending);
              }, 500);
            });
            await flowOf(context, [
              { action: 'goto', url: named(`${opens('sized', to, after)}&on=key`) },
              { action: 'type', selector: '#q', text },
              rest(1500),
            ]);
            late.mockRestore();
            await nap(300);
            expect(await asked(to)).toBeGreaterThanOrEqual(1);
            const reports = await site.reports();
            const keys = (who: string, type: string) =>
              reports
                .filter((report) => report['who'] === who && report['type'] === type)
                .sort(asTold)
                .map((report) => String(report['key']))
                .filter((key) => key !== 'Shift');
            const heard = (await focusTold()).slice(loaded.length);
            measured('what a page is told of a window its keys opened', {
              to,
              after,
              keys: keys('opener', 'keydown').join(''),
              heard,
            });
            got.push({
              to,
              after,
              typed: keys('opener', 'keydown').join(''),
              elsewhere: keys('taker', 'keydown'),
              blurs: heard.filter((event) => event === 'blur@window').length,
              focused: heard.at(-1)?.startsWith('focus@'),
            });
            wanted.push({
              to,
              after,
              typed: text,
              elsewhere: [],
              blurs: 1,
              focused: true,
            });
          });
        }
        expect(got).toEqual(wanted);
      },
    );

    it.runIf(subject.name === 'firefox')(
      'types a text whole, or fails, where a window takes keys of it (F282)',
      async () => {
        // Its accents last: one lost to the window would fail the step, and rightly.
        const secret = 'Zebra 5€ ZEBRA ok öäé';
        /** How often keys were typed again in the texts that are whole. */
        let again = 0;
        const at = (query: string, after = 250) => named(`/fills?after=${String(after)}&${query}`);
        for (const [what, url, ends, text = secret, late = 200] of [
          // Every key the hand still sends within 200 ms of the window's making is lost or not.
          ['plain', at(''), 'whole'],
          ['a window that closes', at(`to=${encodeURIComponent('/closes?ms=0')}`), 'whole'],
          ['a page that swallows keys', at('does=swallows'), 'whole'],
          ['a frame', named(`/fills?frame=${encodeURIComponent(at(''))}`), 'whole'],
          [
            'a frame of another site',
            named(`/fills?frame=${encodeURIComponent(secure('/fills?after=250'))}`),
            'whole',
          ],
          // Written anew, its document and the field are the same: the text can go on.
          ['a page that writes itself anew', at('does=rewrites'), 'either'],
          [
            'a page that puts signs between the letters',
            at('does=formats'),
            'whole',
            'zebraoneandtwo',
          ],
          ['a page that empties its field at a blur', at('does=empties'), 'either'],
          ['a page that goes to another field', at('does=leaves'), 'fails'],
          // Firefox may hold an accent the page did not hear of, and join it to the next key. Now
          // and then the window takes none of them: the text is whole then.
          ['an accent', at('', 0), 'either', 'aéééééé', 600],
          ['an accented capital', at('', 0), 'either', 'aÉÉÉÉÉÉ', 600],
          // A window has the focus and gives it back: `focus` is told, and the page selects all.
          ['a page that selects all at a focus', at('does=selects'), 'either'],
          // The field of an address does not say what is selected in it.
          [
            'an address’s field that selects all at a focus',
            at('does=selects&kind=email'),
            'either',
            'zebra.one@site.test',
          ],
          ['a page written anew that swallows keys', at('does=anew'), 'either'],
        ] as const) {
          // Told so late, a key can be lost and the next one given: nobody can tell then, and the
          // step fails, rightly. A text that can be whole is typed once more, twice at most.
          let left = ends === 'whole' ? 3 : 1;
          const onceMore = (error: unknown) => {
            left = left > 1 && String(error).includes('nobody can tell') ? left - 1 : 0;
            return left > 0;
          };
          const once = async (context: EngineContext) => {
            await site.reset();
            // The engine hears of a window later than it is made, as on a machine that is
            // busy: the keys sent until then are lost.
            const { windows } = (
              context as unknown as {
                parts: { windows: { comings: number; cameAt(nth: number): number | undefined } };
              }
            ).parts;
            const cameAt = windows.cameAt.bind(windows);
            Object.defineProperty(windows, 'comings', {
              configurable: true,
              get: () => {
                let nth = 0;
                while ((cameAt(nth) ?? Number.POSITIVE_INFINITY) < performance.now() - late) {
                  nth += 1;
                }
                return nth;
              },
            });
            // What the page said last each time it was asked for more keys.
            const said: { sent: number; heard: number }[] = [];
            const { ear } = context as unknown as { ear: KeyEar };
            const begin = ear.begin.bind(ear);
            ear.begin = async () => {
              const hearing = await begin();
              return {
                ...hearing,
                heard: async (keys) => {
                  const heard = await hearing.heard(keys);
                  if (said.at(-1)?.sent === keys.length) {
                    said.pop();
                  }
                  const count = heard.is === 'heard' ? heard.count : keys.length;
                  said.push({ sent: keys.length, heard: count });
                  return heard;
                },
              };
            };
            const events: FlowEvent[] = [];
            await context.flow(
              {
                capture: NO_CAPTURE,
                timeout_ms: 60_000,
                behavior: { seed: SEEDS.first },
                actions: [
                  { action: 'goto', url },
                  { action: 'type', selector: '#q', text },
                ],
              },
              env,
              (event) => events.push(event),
            );
            await nap(500);
            const step = events.filter((event) => event.type === 'step').at(-1);
            const values = (await site.reports())
              .filter((report) => report['type'] === 'value')
              .sort(asTold);
            const { value: shown, other } = values.at(-1) ?? {};
            // Without what the page put between the letters.
            const value = String(shown).replaceAll('-', '');
            measured('a text typed as a window took keys of it', {
              what,
              value,
              error: step?.error,
            });
            expect((await asked('/landing')) + (await asked('/closes'))).toBeGreaterThanOrEqual(1);
            // Letters of the text in their order, none twice, some lost with their accents or
            // without; and none in another field.
            const bare = (typed: string) => typed.normalize('NFD').replace(/[\u0300-\u036f´]/g, '');
            let more = Array.from(bare(value));
            for (const letter of bare(text)) {
              more = more.slice(more[0] === letter ? 1 : 0);
            }
            expect([value, more, other]).toEqual([value, [], '']);
            if (onceMore(step?.error)) {
              // A letter in the middle is missing. A key that gives none can be the lost one from
              // the first `€` on, which the field does not show.
              expect(text.slice(0, 6).startsWith(value), value).toBe(false);
              return;
            }
            if (ends === 'whole' || (ends === 'either' && step?.error === null)) {
              expect([what, step?.error, value]).toEqual([what, null, text]);
              again += said.filter(({ sent, heard }) => heard < sent).length;
            } else {
              expect([what, step?.error]).toEqual([
                what,
                expect.stringContaining('something came in front of the page'),
              ]);
              expect(step?.error).not.toMatch(/Zebra|ZEBRA|öäé/);
              // Nothing of it is left for the next request's text.
              await context.flow(
                {
                  capture: NO_CAPTURE,
                  timeout_ms: 60_000,
                  behavior: { seed: SEEDS.first },
                  actions: [
                    { action: 'goto', url: named('/fills?after=600000') },
                    { action: 'type', selector: '#q', text: 'end' },
                  ],
                },
                env,
                () => undefined,
              );
              await vi.waitFor(async () => {
                const last = (await site.reports())
                  .filter((report) => report['type'] === 'value')
                  .at(-1);
                expect(last?.['value']).toBe('end');
              }, 3000);
            }
          };
          while (left > 0) {
            await withContext('takes-keys', once);
          }
        }
        expect(again).toBeGreaterThan(0);
      },
    );

    it.runIf(subject.name === 'firefox')(
      'fails a text whose rest went to a window that was open before it (F282)',
      async () => {
        await withContext('window-again', async (context) => {
          await site.reset();
          const events: FlowEvent[] = [];
          await context.flow(
            {
              capture: NO_CAPTURE,
              timeout_ms: 60_000,
              behavior: { seed: SEEDS.first },
              actions: [
                { action: 'goto', url: named('/fills?does=returns&after=0') },
                { action: 'type', selector: '#q', text: 'ab' },
                rest(1500),
                { action: 'type', selector: '#q', text: 'cdefghijkl' },
              ],
            },
            env,
            (event) => events.push(event),
          );
          const errors = events.flatMap((event) => (event.type === 'step' ? [event.error] : []));
          expect(errors).toEqual([
            null,
            null,
            null,
            expect.stringContaining('another window has the keys'),
          ]);
        });
      },
    );

    it('gives up where the next tab opens each time the page is back, and where the browser does not bring it back (F280)', async () => {
      for (const again of [true, false]) {
        await withContext(`empty-again-${String(again)}`, async (context) => {
          await site.reset();
          const own = context as unknown as Fronts;
          const front = own.front.bind(own);
          let fronts = 0;
          // A browser opens no tab for a script nobody pressed a button for:
          // the press is the test's.
          const spy = vi.spyOn(own, 'front').mockImplementation(async () => {
            fronts += 1;
            if (!again) {
              throw new Error('the tab was not put in front');
            }
            await front();
            await opensAnother(context, fronts);
          });
          const events: FlowEvent[] = [];
          const actions: FlowRequest['actions'] = [
            { action: 'goto', url: named(opens('noopener', '/held')) },
            // Time for one or two goes back: more are tried while a step has time (F533).
            again ? press : { ...press, timeout_ms: 3000 },
            { action: 'type', selector: '#q', text: 'hello' },
          ];
          await context.flow({ capture: NO_CAPTURE, timeout_ms: 60_000, actions }, env, (event) =>
            events.push(event),
          );
          spy.mockRestore();
          const last = events.filter((event) => event.type === 'step').at(-1);
          expect([again, last?.ok]).toEqual([again, false]);
          expect(fronts).toBeGreaterThanOrEqual(again ? 3 : 1);
          expect(fronts).toBeLessThanOrEqual(3);
          expect(last?.error).toContain(again ? 'each of the 3 times' : 'stays in front');
          const reports = await site.reports();
          expect(reports.filter((report) => report['type'] === 'keydown')).toEqual([]);
          expect(await tabsOf(context)).toHaveLength(1);
        });
      }
    });

    it('closes a context cleanly with a pending tab (F280)', async () => {
      const context = await engine.openContext(openRequest(persona, 'pending-closed'));
      const page = named(opens('noopener', '/held'));
      const flow = flowOf(context, [{ action: 'goto', url: page }, press, rest(20_000)]);
      flow.catch(() => undefined);
      await vi.waitFor(async () => {
        expect(await tabsOf(context)).toHaveLength(2);
      }, 10_000);
      await context.close();
      await nap(200);
    });

    it('tells the flow’s page of the look at an empty tab what a person’s look tells it (F280, F282)', async () => {
      // What each browser was measured to tell the page (Chrome 155; Camoufox 156 as a stock
      // Firefox 156 that nothing drives tells it, F282), as the press opens the tab, while
      // the tab is in front, and as the persona comes back, by the events' types and targets.
      const firefox = {
        press: [
          'blur@#document',
          'blur@BUTTON',
          'blur@window',
          'mouseleave',
          'mouseout',
          'pointerleave',
        ],
        hidden: ['visibilitychange@#document:hidden'],
        back: [
          'focus@#document',
          'focus@BUTTON',
          'focus@window',
          'mouseenter',
          'mouseover',
          'pointerenter',
          'visibilitychange@#document:visible',
        ],
      };
      const told: Record<
        string,
        Record<string, { press: string[]; hidden: string[]; back: string[] }>
      > = {
        chromium: {
          window: { press: [], hidden: [], back: ['mousemove'] },
          noopener: { press: ['mouseout'], hidden: [], back: ['mousemove', 'mouseover'] },
        },
        firefox: { window: firefox, noopener: firefox },
      };
      for (const how of ['window', 'noopener']) {
        await withContext(`empty-seen-${how}`, async (context) => {
          await site.reset();
          const page = named(opens(how, '/held'));
          const began = Date.now();
          // When each step ended: the come-back is told before the type step begins.
          const ended: number[] = [];
          const events: FlowEvent[] = [];
          await context.flow(
            {
              capture: NO_CAPTURE,
              behavior: { seed: SEEDS.first },
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: page },
                { action: 'wait_for', ms: 500 },
                { action: 'click', selector: '#open' },
                { action: 'wait_for', ms: 3000 },
                { action: 'type', selector: '#q', text: 'hi' },
              ],
            },
            env,
            (event) => {
              if (event.type === 'step') {
                ended.push(Date.now());
              }
              events.push(event);
            },
          );
          const run = { steps: events.filter((event) => event.type === 'step') };
          await sleep(500);
          const reports = (await site.reports()).filter((report) => report['page'] === 'opener');
          const opened = (await site.requests()).find((request) =>
            request.path.startsWith('/held'),
          );
          const seen = reports
            .filter((report) => report['who'] === 'seen')
            .map((report) => ({
              type: String(report['type']),
              after_open_ms: Number(report['at']) - (opened?.at ?? began),
              visible: report['visible'],
              focus: report['focus'],
              target: report['target'],
              at: [report['x'], report['y']],
              related: report['related'],
            }));
          const keys = reports
            .filter((report) => report['type'] === 'keydown')
            .sort(asTold)
            .map((report) => String(report['key']))
            .join('');
          measured('what the flow’s page was told of an empty tab', {
            how,
            steps: run.steps.map((step) => [step.action, step.error]),
            seen,
            keys,
          });
          expect(run.steps.map((step) => step.error)).toEqual([null, null, null, null, null]);
          expect(keys).toBe('hi');
          // From the focus the press gave its button to the type step, which begins as the
          // rest after the press ends. Not a time of its own: the look takes up to 2 s from
          // when the browser tells of the tab, and on a busy runner the come-back was
          // told past a fixed bound of 2.8 s (F287).
          const typing = (ended[3] ?? Number.POSITIVE_INFINITY) - (opened?.at ?? began);
          const inOrder = [...seen].sort((one, other) => one.after_open_ms - other.after_open_ms);
          // The site is asked for the tab up to 150 ms after the page lost its focus to it on
          // a busy machine (measured): no time tells the two apart.
          const pressed = inOrder.findIndex(
            (event) => event.type === 'focus' && event.target === 'BUTTON',
          );
          const during = inOrder.slice(pressed + 1).filter((event) => event.after_open_ms < typing);
          // The focus and the page's being shown by where they are told, the pointer by type.
          const kind = (event: (typeof seen)[number]) =>
            event.type === 'visibilitychange'
              ? `${event.type}@${String(event.target)}:${String(event.visible)}`
              : ['blur', 'focus'].includes(event.type)
                ? `${event.type}@${String(event.target)}`
                : event.type;
          const kinds = (events: typeof seen) =>
            [...new Set(events.filter((event) => event.type !== 'state').map(kind))].sort();
          // Firefox hides the page some 300 ms after the press (a stock Firefox too) and shows
          // it again as the persona comes back; Chrome tells neither (§10.5). The phases are
          // told apart by those events where they come, as the browser's own time moves them.
          const hides = during.findIndex((event) => kind(event).endsWith(':hidden'));
          const comes =
            hides >= 0
              ? during.findIndex(
                  (event, index) =>
                    index > hides && (kind(event).endsWith(':visible') || event.type === 'focus'),
                )
              : during.findIndex((event) => event.after_open_ms >= 250);
          const backFrom = comes >= 0 ? comes : during.length;
          const press = during.slice(0, hides >= 0 ? hides : backFrom);
          const hidden = hides >= 0 ? during.slice(hides, backFrom) : [];
          const back = during.slice(backFrom);
          // Firefox tells the page that the pointer is over it again as the page is put
          // in front in most looks, not in all: in some it is told only once the hand
          // moves to type. A stock Firefox 156 that nothing drives, a person's hand
          // going back by the keyboard, told it in 8 of 10 looks (measured); the
          // suite's runs on Camoufox in about one in two (F287).
          const maybe =
            subject.name === 'firefox' ? ['mouseenter', 'mouseover', 'pointerenter'] : [];
          const pointer = kinds(back).filter((type) => maybe.includes(type));
          expect([
            how,
            kinds(press),
            kinds(hidden),
            kinds(back).filter((type) => !maybe.includes(type)),
            pointer.length === 0 ? maybe : pointer,
          ]).toEqual([
            how,
            told[subject.name]?.[how]?.press,
            told[subject.name]?.[how]?.hidden,
            told[subject.name]?.[how]?.back.filter((type) => !maybe.includes(type)),
            maybe,
          ]);
          // Not before the look's time, and each `focus` once.
          expect(back[0]?.after_open_ms).toBeGreaterThanOrEqual(HUMAN_BOUNDS.emptyTabMs[0] - 100);
          expect(back.filter((event) => event.type === 'focus')).toHaveLength(
            subject.name === 'firefox' ? 3 : 0,
          );
          // Chrome's page says all along that it is shown and has the focus; Firefox's that
          // it lost the focus at the press and has it back, shown, once the persona is back.
          const states = during.filter((event) => event.type === 'state');
          if (subject.name === 'firefox') {
            expect(states[0]).toMatchObject({ visible: 'visible', focus: false });
            expect(states.at(-1)).toMatchObject({ visible: 'visible', focus: true });
            expect(states.filter((event) => event.focus === true)).toHaveLength(1);
          } else {
            expect(states).toEqual([]);
          }
          // The page had the focus and was shown before the press, from its first script.
          const first = seen.find((event) => event.type === 'state');
          expect(first).toMatchObject({ visible: 'visible', focus: true });
        });
      }
    });

    it('ends a flow without its PDF where the page keeps the print shortcut, and asks for another browser (the third review of #116)', async () => {
      await withContext('flow-print-swallowed', async (context) => {
        const run = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/print/swallowed') },
            // The page hears the keys once it has the keyboard.
            { action: 'click', selector: 'h1', timeout_ms: 10_000 },
          ],
          capture: { ...NO_CAPTURE, dom: true, pdf: {} },
        });
        expect(run.final.ok, JSON.stringify(run)).toBe(true);
        expect(run.final.result).toMatchObject({ status: 200, error: null });
        expect(run.final.result.dom_html).toContain('Not to be printed');
        if (subject.name === 'chromium') {
          // Chrome's prints are the driver's: no key is pressed.
          expect(run.final.result.pdf).not.toBeNull();
          expect(context.worn ?? null).toBeNull();
          return;
        }
        expect(run.final.result.pdf).toBeNull();
        expect(run.final.result.side_effects).toEqual(['beforeprint', 'afterprint']);
        expect(run.final.result.capture_notes).toMatchObject([
          { capture: 'pdf', kind: 'not_taken' },
        ]);
        // No file will come: the next operation runs in a fresh browser.
        expect(context.worn).toContain('a print ended without its file');
      });
    });

    it('shows the answer of a status no browser follows, and names nothing its `Location` points to (the fourth review of #112)', async () => {
      for (const code of [300, 305]) {
        const there = named(`/redirect/status?code=${code}`);
        const run = await withContext(`flow-redirect-${code}`, (context) =>
          flow(context, {
            timeout_ms: 40_000,
            actions: [
              { action: 'goto', url: named(`/onward?to=${encodeURIComponent(there)}`) },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
              { action: 'wait_for', selector: 'h1', timeout_ms: 8000 },
              { action: 'assert', text_contains: 'Several choices' },
            ],
          }),
        );
        expect(run.final.ok, JSON.stringify(run)).toBe(true);
        expect(run.final.result).toMatchObject({
          final_url: there,
          status: code,
          error: null,
          unanswered_url: null,
        });
      }
    });

    it('keeps the words of a short wait for the page a click sent the tab to (review of #112)', async () => {
      const slow = named('/slow?ms=30000');
      const run = await withContext('flow-onward-short-wait', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: named('/onward?ms=30000') },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            // Shorter than the read limit: the page may yet come, and the
            // step failed on its own.
            { action: 'wait_for', url: '**/slow*', timeout_ms: 2000 },
          ],
        }),
      );
      const step = run.steps.at(-1);
      // The hand's click itself takes its usual time (41a88333 gave it room).
      expect(run.steps.find((done) => done.action === 'click')?.duration_ms ?? 0).toBeLessThan(
        5000,
      );
      expect(step).toMatchObject({ action: 'wait_for', ok: false });
      expect(step?.error ?? '').toMatch(/^the URL did not match/);
      expect(run.final.result.unanswered_url).toBe(slow);
      // The last page waited for the document until its time was over, in
      // both browsers (F235).
      expect(run.final.result.error).toMatchObject({ code: 'timeout' });
      expect(run.final.result.error?.message).toContain(slow);
    });

    it.each(['1', 'first'])(
      'waits on through the page changing its own address while the tab waits for where a click sent it (relabel=%s, review of #112)',
      async (relabel) => {
        const slow = named('/slow?ms=30000');
        const run = await withContext('flow-onward-relabel', (context) =>
          flow(context, {
            timeout_ms: 40_000,
            actions: [
              { action: 'goto', url: named(`/onward?ms=30000&relabel=${relabel}`) },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
              { action: 'wait_for', ms: 1000 },
              { action: 'assert', text_contains: 'Onward' },
            ],
          }),
        );
        const step = run.steps.at(-1);
        // The hand's click itself takes its usual time (41a88333 gave it room).
        expect(run.steps.find((done) => done.action === 'click')?.duration_ms ?? 0).toBeLessThan(
          5000,
        );
        expect(run.final.result.error?.message ?? '').not.toContain('renderer is stuck');
        // Still the wait for the page the click sent the tab to, in both
        // browsers: Firefox's page before answers the assert no more (F235).
        expect(step?.error ?? '').toMatch(/^timeout: /);
        expect(step?.error).toContain(slow);
        expect(run.final.result.unanswered_url).toBe(slow);
      },
    );

    it('waits for nothing after a click the browser broke off or refused to follow (review of #112)', async () => {
      for (const to of [
        '/status/not-modified?id=click-kept',
        '/guard/redirect?to=file%3A%2F%2F%2Fetc%2Fhosts',
      ]) {
        const run = await withContext('flow-onward-ended', (context) =>
          flow(context, {
            timeout_ms: 30_000,
            actions: [
              { action: 'goto', url: named(`/onward?to=${encodeURIComponent(to)}`) },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
              { action: 'wait_for', ms: 500 },
              {
                action: 'extract',
                capture: {
                  dom: true,
                  raw: false,
                  xhr: null,
                  console: false,
                  screenshot: null,
                  pdf: null,
                },
              },
            ],
          }),
        );
        // The browser ended the navigation at once: nothing waited for a
        // document that will not come. (A click to an address the browser
        // refuses to load fails as such, F102.)
        for (const step of run.steps) {
          expect(step.duration_ms).toBeLessThan(5000);
          expect(step.error ?? '').not.toMatch(/^timeout: /);
          expect(step.error ?? '').not.toContain('renderer is stuck');
        }
        expect(run.steps[1]).toMatchObject({ action: 'click' });
        expect(run.final.result.error?.code ?? null).not.toBe('timeout');
        expect(run.final.result.error?.message ?? '').not.toContain('renderer is stuck');
      }
    });

    it('names the last hop of a redirect that never answered, after a goto (QA round four, sched-01)', async () => {
      const slow = named('/slow?ms=15000');
      const twice = `/guard/redirect?to=${encodeURIComponent(`/guard/redirect?to=${encodeURIComponent('/slow?ms=15000')}`)}`;
      const went = await withContext('flow-redirect-goto', (context) =>
        flow(context, {
          timeout_ms: 30_000,
          actions: [
            { action: 'goto', url: named('/landing') },
            { action: 'goto', url: named(twice), timeout_ms: 3000 },
          ],
        }),
      );
      // The tab still shows the page before; the address that never
      // answered is the redirect's last hop, not the goto's own.
      expect(went.final.result.final_url).toBe(named('/landing'));
      expect(went.final.result.status).toBe(200);
      expect(went.final.result.unanswered_url).toBe(slow);
    });

    it('names nothing of a redirect still under way once the persona went back from it (review of #95)', async () => {
      // The hand's click, whose redirect leads where nothing answers, and
      // the way back before anything came: the page that comes back names
      // nothing of the navigation the persona abandoned.
      const back = await withContext('flow-redirect-back', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: named('/') },
            { action: 'goto', url: named('/onward?via=redirect') },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            { action: 'back', human: false, timeout_ms: 8000 },
          ],
        }),
      );
      const { status, final_url, unanswered_url, error, documents } = back.final.result;
      const said = JSON.stringify({
        status,
        documents,
        steps: back.steps.map((step) => [step.action, step.ok, step.duration_ms, step.error]),
      });
      // Chrome's reads wait for the redirect still under way: none of the
      // steps took the page for one that answers no read, and the way back
      // saw its page load (QA round four flow-01, F253).
      expect(back.final.ok, said).toBe(true);
      expect(back.steps.at(-1), said).toMatchObject({ action: 'back', ok: true, error: null });
      // The way back broke the redirect off and went to the page before;
      // the driver's word for the load it broke off is no failure of the
      // way back's (review of #101), and what it tells of that load late
      // says nothing of the page that came back (F351, F353).
      expect({ status, final_url, unanswered_url, error }, said).toEqual({
        status: 200,
        final_url: named('/'),
        unanswered_url: null,
        error: null,
      });
    });

    it('goes back out of a layer that has no address of its own, and then to the page before', async () => {
      const page = named('/layered');
      for (const human of [false, true]) {
        const run = await withContext(`back-layer-${human ? 'keys' : 'driver'}`, (context) =>
          flow(context, {
            timeout_ms: 60_000,
            actions: [
              { action: 'goto', url: named('/landing') },
              { action: 'goto', url: page },
              { action: 'click', selector: '#open' },
              { action: 'back', human },
              { action: 'assert', text_contains: 'closed again' },
              { action: 'back', human },
            ],
          }),
        );
        const said = JSON.stringify(run.steps.map((step) => [step.action, step.ok, step.error]));
        expect(run.final.ok, said).toBe(true);
        expect(run.final.result.final_url).toBe(named('/landing'));
      }
    });

    it('goes back from a page whose next one has not answered at all, by the driver as by the keys (F352)', async () => {
      await withContext('flow-back-unanswered', async (context) => {
        for (const human of [false, true]) {
          const back = await flow(context, {
            timeout_ms: 40_000,
            actions: [
              { action: 'goto', url: named('/') },
              { action: 'goto', url: named('/onward') },
              { action: 'click', selector: '#onward', timeout_ms: 8000 },
              { action: 'back', human, timeout_ms: 8000 },
            ],
          });
          const { status, final_url, unanswered_url, error, documents } = back.final.result;
          const said = JSON.stringify({
            human,
            documents,
            steps: back.steps.map((step) => [step.action, step.ok, step.duration_ms, step.error]),
          });
          expect(back.final.ok, said).toBe(true);
          expect({ status, final_url, unanswered_url, error }, said).toEqual({
            status: 200,
            final_url: named('/'),
            unanswered_url: null,
            error: null,
          });
          // The site was asked for it all the same.
          expect(documents, said).toContain(named('/slow?ms=15000'));
        }
      });
    });

    it('takes the page a click led to for no page before, whenever it comes (F734)', async () => {
      await withContext('flow-back-overtaken', async (context) => {
        const start = '/onward?to=';
        for (const [human, first] of [
          [false, false],
          [true, false],
          [true, true],
        ] as const) {
          for (const ms of [1500, 2000, 2500]) {
            for (const [to, status] of [
              [`/slow?ms=${ms}`, 200],
              [`/status/empty?status=404&ms=${ms}`, 404],
            ] as const) {
              const from = named(`${start}${encodeURIComponent(to)}`);
              const run = await flow(context, {
                timeout_ms: 60_000,
                actions: [
                  // With a page before it, there is one to go back to at any time.
                  ...(first ? [{ action: 'goto', url: named('/landing') } as const] : []),
                  { action: 'goto', url: from },
                  { action: 'click', selector: '#onward', timeout_ms: 8000 },
                  { action: 'back', human, timeout_ms: 20_000 },
                ],
              });
              const steps = run.steps.map((step) => [step.action, step.ok, step.error]);
              const { final_url, status: came } = run.final.result;
              const said = JSON.stringify({ human, first, to, steps, final_url, came });
              const back = run.steps.find((step) => step.action === 'back');
              if (back?.ok === true) {
                // From the page that came, or from the one before it.
                expect([from, named('/landing')], said).toContain(final_url);
                expect(came, said).toBe(200);
              } else if (final_url === from) {
                // The page came as the keys went down: the step says which.
                expect(back?.error, said).toContain(`could not load ${named(to)}`);
              } else {
                expect([final_url, came], said).toEqual([named(to), status]);
              }
              expect(back?.duration_ms ?? 0, said).toBeLessThan(10_000);
            }
          }
        }
      });
    });

    it('goes back to the page that the click before leads to again, kept by the browser or not (F734)', async () => {
      await withContext('flow-back-same-address', async (context) => {
        for (const human of [false, true]) {
          for (const to of ['/slow?ms=2500', '/slow?ms=2500&unkept=1']) {
            const from = named(`/onward?to=${encodeURIComponent(to)}`);
            const run = await flow(context, {
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: named(to) },
                { action: 'goto', url: from },
                { action: 'click', selector: '#onward', timeout_ms: 8000 },
                { action: 'back', human, timeout_ms: 20_000 },
              ],
            });
            const steps = run.steps.map((step) => [step.action, step.ok, step.error]);
            const { final_url, status, title } = run.final.result;
            const said = JSON.stringify({ human, to, steps, final_url, status, title });
            expect(run.steps.at(-1), said).toMatchObject({ action: 'back', ok: true });
            // To the page before, or from the click's own page where that came first.
            expect([named(to), from], said).toContain(final_url);
            expect(status, said).toBe(200);
            expect(run.steps.at(-1)?.duration_ms, said).toBeLessThan(10_000);
          }
        }
      });
    });

    it('names the last hop of a second navigation started while a redirect was under way (review of #101)', async () => {
      // The hand's click passes on once the first 302 came, the redirect
      // still under way; the next step's own redirect leads where nothing
      // answers. It left the page the tab shows, and its last hop is named.
      const twice = `/guard/redirect?to=${encodeURIComponent(`/guard/redirect?to=${encodeURIComponent('/slow?ms=15000')}`)}`;
      const second = await withContext('flow-redirect-second', (context) =>
        flow(context, {
          timeout_ms: 40_000,
          actions: [
            { action: 'goto', url: named('/onward?via=redirect') },
            // Room for the hand on a busy host: the click passes on as
            // soon as the first 302 came.
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
            { action: 'goto', url: named(twice), timeout_ms: 3000 },
          ],
        }),
      );
      expect(
        second.steps.map((step) => [step.action, step.ok]),
        JSON.stringify(second.steps.map((step) => [step.action, step.error, step.duration_ms])),
      ).toEqual([
        ['goto', true],
        ['click', true],
        ['goto', false],
      ]);
      expect(second.final.result.final_url).toBe(named('/onward?via=redirect'));
      expect(second.final.result.unanswered_url).toBe(named('/slow?ms=15000'));
    });

    it('names nothing a page that came back was once sent on to (review of #95)', async () => {
      // The driver's click: Chrome's waits until the redirect's last page
      // committed, Firefox's does not. Either way the way back restores a
      // page whose departure was answered, and it names nothing.
      const back = await withContext('flow-redirect-back-committed', (context) =>
        flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/') },
            { action: 'goto', url: named('/onward?via=redirect') },
            { action: 'click', selector: '#onward', human: false },
            { action: 'wait_for', ms: 500 },
            { action: 'back', human: false, timeout_ms: 8000 },
          ],
        }),
      );
      expect(back.final.ok).toBe(true);
      expect(back.steps.at(-1)).toMatchObject({ action: 'back', ok: true, error: null });
      expect(back.final.result.final_url).toBe(named('/onward?via=redirect'));
      expect(back.final.result.unanswered_url).toBeNull();
    });

    it('names nothing of a redirect that arrived at a page that answered (review of #95)', async () => {
      const arrived = await withContext('flow-redirect-arrives', (context) =>
        flow(context, {
          timeout_ms: 30_000,
          actions: [
            { action: 'goto', url: named('/') },
            {
              action: 'goto',
              url: named(`/guard/redirect?to=${encodeURIComponent('/landing')}`),
            },
          ],
        }),
      );
      expect(arrived.final.ok).toBe(true);
      expect(arrived.final.result.final_url).toBe(named('/landing'));
      expect(arrived.final.result.unanswered_url).toBeNull();
    });

    it('names the last hop of a redirect that never answered, after a click (QA round four, sched-01)', async () => {
      const slow = named('/slow?ms=15000');
      const clicked = await withContext('flow-redirect-click', (context) =>
        flow(context, {
          timeout_ms: 30_000,
          actions: [
            { action: 'goto', url: named('/onward?via=redirect') },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
          ],
        }),
      );
      expect(clicked.final.result.final_url).toBe(named('/onward?via=redirect'));
      expect(clicked.final.result.unanswered_url).toBe(slow);
      // The click did its work; the page it led to never came: the flow
      // ends as that address's timeout in both browsers, not `ok` with the
      // page before the click (F235).
      expect(
        clicked.steps.map((step) => [step.action, step.ok]),
        JSON.stringify(clicked.steps),
      ).toEqual([
        ['goto', true],
        ['click', true],
      ]);
      // Not held for the page that has not answered: its watch is 1.2 s (F733).
      expect(clicked.steps[1]?.duration_ms ?? Infinity).toBeLessThan(6000);
      expect(clicked.final.result.error).toMatchObject({ code: 'timeout' });
      expect(clicked.final.result.error?.message).toContain(slow);
    });

    it('names where a page that answered with a server error sent the tab, and keeps its own status (sched-01)', async () => {
      const run = await withContext('flow-erred-onward', (context) =>
        flow(context, {
          timeout_ms: 30_000,
          actions: [
            { action: 'goto', url: named('/onward?status=503') },
            { action: 'click', selector: '#onward', timeout_ms: 8000 },
          ],
        }),
      );
      // The page shown is the 503's, of its own site; where it sent the
      // tab is named apart, for Kage to tell the two failures apart.
      expect(run.final.result.final_url).toBe(named('/onward?status=503'));
      expect(run.final.result.status).toBe(503);
      expect(run.final.result.unanswered_url).toBe(named('/slow?ms=15000'));
      // As after any click whose page never came, in both browsers (F235).
      expect(run.steps.map((step) => [step.action, step.ok])).toEqual([
        ['goto', true],
        ['click', true],
      ]);
      expect(run.final.result.error).toMatchObject({ code: 'timeout' });
      expect(run.final.result.error?.message).toContain(named('/slow?ms=15000'));
    });

    it('runs the other steps of a flow, by the driver when told, and stops at the first failure', async () => {
      const run = await withContext('flow-rest', (context) =>
        flow(context, {
          timeout_ms: 120_000,
          actions: [
            { action: 'goto', url: named('/') },
            { action: 'wait_for', network_idle: true },
            { action: 'click', selector: '#next' },
            { action: 'wait_for', url: '**/listing?page=2' },
            { action: 'assert', text_contains: 'Listing' },
            { action: 'back' },
            { action: 'wait_for', selector: '#items' },
            { action: 'press', key: 'End' },
            { action: 'scroll', depth: 0.2, human: false },
            { action: 'hover', selector: '#title', human: false },
            { action: 'click', selector: '#next', human: false },
            { action: 'wait_for', selector: '#referer' },
            { action: 'screenshot', options: { full_page: false, format: 'png' } },
            { action: 'pdf', options: {} },
            {
              action: 'extract',
              capture: { ...DOM, xhr: { content_types: ['application/json'], max_bytes: 10_000 } },
            },
            { action: 'assert', selector: '#no-such-element' },
            { action: 'goto', url: named('/landing') },
          ],
        }),
      );
      const failed = run.steps.find((step) => !step.ok);
      expect(run.steps.filter((step) => step.ok).map((step) => step.action)).toEqual([
        'goto',
        'wait_for',
        'click',
        'wait_for',
        'assert',
        'back',
        'wait_for',
        'press',
        'scroll',
        'hover',
        'click',
        'wait_for',
        'screenshot',
        'pdf',
        'extract',
      ]);
      // The step that fails ends the flow: the one after it never runs.
      expect(failed).toMatchObject({
        index: 15,
        action: 'assert',
        error: 'no element matches #no-such-element',
      });
      expect(run.steps).toHaveLength(16);
      expect(run.final).toMatchObject({
        ok: false,
        result: { final_url: named('/listing?page=2') },
      });
      const captured = (action: string) =>
        run.steps.find((step) => step.action === action)?.capture;
      expect(captured('screenshot')?.screenshot?.content_type).toBe('image/png');
      expect(captured('pdf')?.pdf?.content_type).toBe('application/pdf');
      expect(captured('extract')?.dom_html).toContain('<h1>Listing</h1>');
      expect(captured('extract')).toMatchObject({
        status: 200,
        final_url: named('/listing?page=2'),
      });
      // The driver's click is a click too: the link was followed with its referer.
      expect(captured('extract')?.dom_html).toContain(`<p id="referer">${named('/')}</p>`);

      const timed = await withContext('flow-timeout', (context) =>
        flow(context, {
          actions: [
            { action: 'goto', url: named('/landing') },
            { action: 'wait_for', selector: '#never', timeout_ms: 600 },
          ],
        }),
      );
      expect(timed.steps[1]).toMatchObject({
        ok: false,
        error: 'no element matched #never within 600 ms',
      });
      expect(timed.final.ok).toBe(false);
    });

    it('waits for the requests that run now, whatever was quiet before them (F542)', async () => {
      await withContext('network-late', async (context) => {
        for (const how of ['late=2500', 'slow=6500']) {
          const run = await flow(context, {
            timeout_ms: 60_000,
            actions: [
              { action: 'goto', url: named(`/network?${how}`) },
              { action: 'wait_for', selector: 'body[data-asked]' },
              { action: 'wait_for', network_idle: true },
              { action: 'assert', selector: 'body[data-answered]' },
            ],
          });
          expect(
            run.steps.map((step) => [step.action, step.ok]),
            how,
          ).toEqual([
            ['goto', true],
            ['wait_for', true],
            ['wait_for', true],
            ['assert', true],
          ]);
        }
      });
    });

    // It names the time that was left, which can be a millisecond or two less than the step's.
    const notIdle = expect.stringMatching(
      /^the network was not idle within (3000|29\d\d) ms$/,
    ) as string;
    it('counts no request whose end nobody tells, and fails a wait for one that is not answered (F543)', async () => {
      await withContext('network-idle', async (context) => {
        const idle = (timeout_ms: number) =>
          ({ action: 'wait_for', network_idle: true, timeout_ms }) as const;
        for (const how of ['unread', 'events']) {
          const visit = await go(context, named(`/network?${how}`), {
            wait: { until: 'network_idle' },
            timeout_ms: 15_000,
          });
          expect(visit.error, how).toBeNull();
          const run = await flow(context, {
            actions: [{ action: 'goto', url: named(`/network?${how}`) }, idle(12_000)],
          });
          expect(run.steps[1], how).toMatchObject({ ok: true });
        }
        // What a frame that is gone had asked for, and a page the tab left.
        const gone = await flow(context, {
          actions: [
            {
              action: 'goto',
              url: named(`/network?frame=${encodeURIComponent(secure('/network?hang'))}`),
            },
            { action: 'wait_for', selector: 'body[data-alone]' },
            idle(8000),
            { action: 'goto', url: named('/network?hang') },
            { action: 'back' },
            idle(8000),
            { action: 'goto', url: named('/network?hang') },
            { action: 'goto', url: named('/landing') },
            idle(8000),
          ],
        });
        expect(gone.steps.map((step) => [step.action, step.ok])).toEqual([
          ['goto', true],
          ['wait_for', true],
          ['wait_for', true],
          ['goto', true],
          ['back', true],
          ['wait_for', true],
          ['goto', true],
          ['goto', true],
          ['wait_for', true],
        ]);
        for (const how of ['hang', 'stream']) {
          const hangs = await flow(context, {
            actions: [{ action: 'goto', url: named(`/network?${how}`) }, idle(3000)],
          });
          expect(hangs.steps[1], how).toMatchObject({
            ok: false,
            error: notIdle,
          });
        }
        const late = await go(context, named('/network?hang'), {
          wait: { until: 'network_idle' },
          timeout_ms: 5000,
        });
        expect(late).toMatchObject({ status: 200, title: 'Network', error: { code: 'timeout' } });
      });
    });

    it('waits for nothing of a page whose own way back led to a page the browser kept (F681)', async () => {
      await withContext('network-restored', async (context) => {
        const idle = (timeout_ms: number) =>
          ({ action: 'wait_for', network_idle: true, timeout_ms }) as const;
        // Chrome kept the page; Camoufox loads it anew.
        const kept = subject.name === 'chromium' ? 'true' : 'false';
        for (const by of ['click', 'itself']) {
          const { steps } = await flow(context, {
            timeout_ms: 60_000,
            actions: [
              { action: 'goto', url: named(`/network/first?by=${by}`) },
              { action: 'click', selector: '#onward' },
              ...(by === 'click'
                ? ([
                    { action: 'wait_for', selector: 'body[data-asked]' },
                    { action: 'click', selector: '#back' },
                  ] as const)
                : []),
              { action: 'wait_for', selector: `body[data-kept="${kept}"]`, timeout_ms: 10_000 },
              { action: 'assert', selector: '#onward' },
              idle(8000),
            ],
          });
          const said = JSON.stringify(steps);
          expect(steps, said).toHaveLength(by === 'click' ? 7 : 5);
          expect(
            steps.every((step) => step.ok),
            said,
          ).toBe(true);
        }
        // Another address of the same page lets go of nothing it asked for.
        const { steps } = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/network/second') },
            { action: 'wait_for', selector: 'body[data-asked]' },
            { action: 'click', selector: '#push' },
            { action: 'click', selector: '#part' },
            { action: 'click', selector: '#back' },
            idle(3000),
          ],
        });
        expect(steps.at(-1), JSON.stringify(steps)).toMatchObject({
          index: 5,
          ok: false,
          error: notIdle,
        });
      });
    });

    it('paces a flow when asked: stays on a page before it acts, and never as long between two clicks', async () => {
      const floor = 2200;
      // Every dwell and every thinking time is a rest the hand is told to
      // take, so a rest is seen here as it is asked for, on any machine.
      const rest = vi.spyOn(Human.prototype, 'dwell');
      const rests = () => rest.mock.calls.map(([ms, { wander }]) => ({ ms, wander }));
      onTestFinished(() => {
        rest.mockRestore();
      });
      const run = await withContext('flow-paced', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.other, pace: { dwell_ms: 3000, min_dwell_ms: floor } },
          timeout_ms: 200_000,
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'click', selector: '#target' },
            { action: 'click', selector: '#second' },
            { action: 'click', selector: '#target' },
            { action: 'click', selector: '#second' },
            { action: 'wait_for', ms: 400 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.map((step) => [step.action, step.ok, step.error])).toEqual(
        ['goto', 'click', 'click', 'click', 'click', 'wait_for', 'extract'].map((action) => [
          action,
          true,
          null,
        ]),
      );
      const report = inputReportOf(run.steps.at(-1)?.capture?.dom_html ?? null);
      expect(inputStatistics(report).untrusted).toBe(0);
      // The recorder counts from the moment its script ran. An unpaced flow
      // clicks one to two seconds after that (measured: 0.95 to 1.19 s in
      // M9, 1.65 s since the hand waits for the page to draw).
      const clicks = report.events
        .filter((event) => event.type === 'click')
        .map((event) => event.t);
      expect(clicks).toHaveLength(4);
      const [first] = clicks;
      expect(first).toBeGreaterThan(floor);
      // The hand was seen on its way there: no click out of nowhere.
      const moves = report.events.filter((event) => event.type === 'mousemove');
      expect(moves.some((event) => event.t > floor && event.t < (first ?? 0))).toBe(true);
      expect(run.final.behavior?.positions).toBeGreaterThan(5);
      // And it did not set out the moment the page was there: while the
      // persona dwelled, the pointer rested. (Chrome itself tells a page
      // that has just loaded where a resting pointer is, with one
      // `mousemove` about 100 ms in; that one is the browser's, as it is on
      // a person's machine. An unpaced flow has a whole path there.)
      expect(moves.filter((event) => event.t < floor).length).toBeLessThanOrEqual(2);
      // What a page measures most easily is how long nothing happens after
      // a click. Without a pace that was the watch for a navigation, the
      // same 1207 to 1218 ms every time (measured); now a thinking time of
      // the persona's own follows the watch.
      const [shortest] = HUMAN_BOUNDS.thinkingMs;
      const quiet = clicks.slice(0, -1).map((at) => {
        const next = report.events.find((event) => event.type === 'mousemove' && event.t > at);
        return (next?.t ?? Number.NaN) - at;
      });
      expect(quiet).toHaveLength(3);
      for (const time of quiet) {
        expect(time).toBeGreaterThan(1200 + shortest);
      }
      expect(
        Math.max(...quiet) - Math.min(...quiet),
        `quiet for ${quiet.join(', ')}`,
      ).toBeGreaterThan(30);
      // And so from one click to the next: never a constant.
      const gaps = clicks.slice(1).map((at, index) => at - (clicks[index] ?? 0));
      expect(Math.max(...gaps) - Math.min(...gaps), `the gaps ${gaps.join(', ')}`).toBeGreaterThan(
        30,
      );
      // Each step says what of its time was pacing: the dwell after the
      // page loaded, the thinking time before every click but the first,
      // nothing for the steps that only read.
      const paced = run.steps.map((step) => step.paced_ms ?? Number.NaN);
      expect(paced[0]).toBeGreaterThanOrEqual(floor);
      expect(paced[1]).toBe(0);
      for (const thinking of paced.slice(2, 5)) {
        expect(thinking).toBeGreaterThanOrEqual(HUMAN_BOUNDS.thinkingMs[0]);
        expect(thinking).toBeLessThanOrEqual(HUMAN_BOUNDS.thinkingMs[1] + 250);
      }
      expect(paced.slice(5)).toEqual([0, 0]);
      for (const step of run.steps) {
        expect(step.duration_ms).toBeGreaterThanOrEqual(step.paced_ms ?? Number.NaN);
      }
      expect(run.final.behavior).toMatchObject({ seed: SEEDS.other, clicks: 4 });
      expect(run.final.behavior?.dwell_ms).toBeGreaterThanOrEqual(floor);
      expect(Math.abs((run.final.behavior?.dwell_ms ?? 0) - (paced[0] ?? 0))).toBeLessThan(250);
      // The hand rested for those four and for nothing else, the first time
      // for the dwell.
      expect(rests().map(({ wander }) => wander)).toEqual([true, false, false, false]);
      expect(rests()[0]?.ms).toBeGreaterThanOrEqual(floor);

      // The same flow without a pace is what it was: no dwell, nothing reported.
      rest.mockClear();
      const bare = await withContext('flow-unpaced', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first },
          actions: [
            { action: 'goto', url: named('/input/') },
            { action: 'click', selector: '#target' },
            { action: 'wait_for', ms: 400 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(bare.steps.map((step) => step.paced_ms)).toEqual([null, null, null, null]);
      expect(bare.final.behavior).toMatchObject({ dwell_ms: 0, clicks: 1 });
      // Nor did it rest without saying so, however short.
      expect(rests()).toEqual([]);
      const unpaced = inputReportOf(bare.steps.at(-1)?.capture?.dom_html ?? null);
      const hasty = unpaced.events;
      // The hand acts on a page once it has drawn (spec §10.4), and the page
      // says when it drew its first two frames.
      const drawnAt = unpaced.drawn?.[1] ?? Number.NaN;
      measured('a click without a pace', {
        drawn: unpaced.drawn ?? null,
        events: kinds(hasty),
        moves: hasty
          .filter((event) => event.type === 'mousemove')
          .map((event) => [event.t, event.x, event.y]),
      });
      expect(drawnAt).toBeGreaterThanOrEqual(0);
      const clickedAt = hasty.find((event) => event.type === 'click')?.t ?? Number.NaN;
      // Nor did anything else hold the click for as long as the paced flow
      // dwelled (5.2 s with its seed), counted from the page's second frame.
      // The time the hand takes there is the machine's to say: in Firefox
      // 1.7 s with a CPU to itself and up to 3.8 s with half of one
      // (measured), so the floor of 2200 ms was no limit for it.
      expect(clickedAt - drawnAt).toBeLessThan(paced[0] ?? Number.NaN);
      // The hand was on its way there: the page saw the pointer move after it
      // was drawn and before the click, along the path the hand reports.
      // This counted the page's mouse moves before 2200 ms from the
      // recorder's start (more than 5), which a loaded machine fails twice
      // over: it draws the page late (the second frame at up to 2.5 s,
      // measured) and tells it of a path in as few events as it drew
      // frames meanwhile (1 to 18 for the same path of about 0.9 s,
      // measured; the page is plain http, so it cannot ask for the
      // positions of each event). How a path looks to a page is the input
      // test's, and the paced flow above shows the page a path at rest.
      expect(
        hasty.some(
          (event) => event.type === 'mousemove' && event.t >= drawnAt && event.t <= clickedAt,
        ),
      ).toBe(true);
      expect(bare.final.behavior?.positions).toBeGreaterThan(5);
    });

    it('goes back to a page the browser kept, by the driver and by the keyboard, and captures that page', async () => {
      const listing = named('/listing?page=2');
      for (const human of [false, true]) {
        const run = await withContext(`back-${human ? 'keyboard' : 'driver'}`, (context) =>
          flow(context, {
            timeout_ms: 120_000,
            actions: [
              { action: 'goto', url: listing },
              // Left for a page that came by two redirects, with a header the listing has not.
              { action: 'goto', url: named('/redirect/a') },
              { action: 'extract', capture: DOM },
              { action: 'back', human, timeout_ms: 10_000 },
              { action: 'wait_for', url: '**/listing?page=2', timeout_ms: 5000 },
              { action: 'extract', capture: DOM },
            ],
          }),
        );
        const how = human ? 'by the keyboard' : 'by the driver';
        expect(
          run.steps.filter((step) => !step.ok),
          how,
        ).toEqual([]);
        const [left, back] = run.steps
          .filter((step) => step.action === 'extract')
          .map((step) => step.capture);
        expect(left, how).toMatchObject({
          final_url: named('/landing?from=redirect'),
          status: 200,
          title: 'Landing',
        });
        expect(left?.redirects, how).toHaveLength(2);
        // Well inside its budget: a page out of the back/forward cache
        // fires no `load`, and nothing here waits for one.
        const went = run.steps.find((step) => step.action === 'back');
        expect(went?.duration_ms, how).toBeLessThan(3000);
        expect(run.steps.find((step) => step.action === 'wait_for')?.duration_ms, how).toBeLessThan(
          2000,
        );
        // The page that came back, with its own answer: not the status,
        // the headers and the redirects of the page that was left.
        expect(back, how).toMatchObject({
          url: listing,
          final_url: listing,
          status: 200,
          title: 'Listing, page 2',
          redirects: [],
          error: null,
        });
        expect(back?.dom_html, how).toContain('<h1>Listing</h1>');
        expect(
          back?.headers.map((header) => header.name),
          how,
        ).toContain('content-type');
        expect(
          back?.headers.find((header) => header.name === 'x-fixture'),
          how,
        ).toBeUndefined();
        expect(run.final.result, how).toMatchObject({ final_url: listing, status: 200 });
      }
    });

    it('goes back to a page with a status of its own, never to one from before the flow, and nowhere when there is none (F633)', async () => {
      await withContext('back-more', async (context) => {
        // A page that answered 404, left for one that answered 200.
        const missing = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/status/404') },
            { action: 'goto', url: named('/landing') },
            { action: 'back', human: false, timeout_ms: 10_000 },
            { action: 'extract', capture: DOM },
          ],
        });
        expect(missing.steps.filter((step) => !step.ok)).toEqual([]);
        expect(missing.steps.at(-1)?.capture).toMatchObject({
          final_url: named('/status/404'),
          status: 404,
          title: 'Not found',
        });

        // A page a navigation loaded before the flow is not the flow's
        // (F96): the flow starts in a fresh tab, and its way back from its
        // first page has nowhere to go. The tab stays on that page.
        await go(context, named('/listing?page=2'));
        const earlier = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'goto', url: named('/landing') },
            { action: 'back', human: false, timeout_ms: 10_000 },
            { action: 'extract', capture: DOM },
          ],
        });
        expect(earlier.steps.map((step) => [step.action, step.ok])).toEqual([
          ['goto', true],
          ['back', false],
        ]);
        expect(earlier.steps[1]?.error).toMatch(/^there is no page to go back to/);
        expect(earlier.final.ok).toBe(false);
        expect(earlier.final.result).toMatchObject({
          final_url: named('/landing'),
          status: 200,
          title: 'Landing',
        });

        // A flow that reads before it loads anything reads the fresh tab:
        // no document, no address of anyone's, and nothing to go back to.
        await go(context, named('/landing'));
        const unseen = await flow(context, {
          timeout_ms: 60_000,
          actions: [
            { action: 'extract', capture: DOM },
            { action: 'back', human: false, timeout_ms: 10_000 },
          ],
        });
        expect(unseen.steps.map((step) => [step.action, step.ok])).toEqual([
          ['extract', true],
          ['back', false],
        ]);
        expect(unseen.steps[0]?.capture).toMatchObject({
          final_url: 'about:blank',
          status: null,
          title: null,
          dom_html: null,
          error: null,
          missing: [{ what: 'dom_html', reason: 'no_document' }],
        });
        expect(unseen.final.result).toMatchObject({ final_url: 'about:blank', dom_html: null });
        // Nor has one whose first address is a file (F633).
        const filed = await flow(context, {
          timeout_ms: 60_000,
          capture: DOM,
          actions: [{ action: 'goto', url: named('/download?first') }],
        });
        expect(filed.final.result).toMatchObject({
          error: null,
          dom_html: null,
          missing: [{ what: 'dom_html', reason: 'no_document' }],
        });
      });

      // No entry to go back to: the step says so, soon, and the flow ends,
      // by the keyboard as by the driver (F38: the keys used to report
      // success after watching five seconds of nothing). The blank page the
      // tab began with is no page to go back to either, and the tab stays
      // where it is (F96).
      for (const human of [false, true]) {
        const how = human ? 'by the keyboard' : 'by the driver';
        const nowhere = await withContext(
          `back-nowhere-${human ? 'keyboard' : 'driver'}`,
          (context) =>
            flow(context, {
              timeout_ms: 60_000,
              actions: [
                { action: 'goto', url: named('/landing') },
                { action: 'back', human, timeout_ms: 10_000 },
                { action: 'extract', capture: DOM },
              ],
            }),
        );
        expect(
          nowhere.steps.map((step) => [step.action, step.ok]),
          how,
        ).toEqual([
          ['goto', true],
          ['back', false],
        ]);
        const failed = nowhere.steps[1];
        expect(failed, how).toMatchObject({ action: 'back', capture: null });
        expect(failed?.error, how).toMatch(/^there is no page to go back to/);
        expect(failed?.duration_ms, how).toBeLessThan(4000);
        expect(nowhere.final.ok, how).toBe(false);
        expect(nowhere.final.result, how).toMatchObject({
          final_url: named('/landing'),
          status: 200,
        });
      }
    });

    it('starts every request in a fresh tab whose window reads the same, and a crawl goes on in the tab it names (F96)', async () => {
      await withContext('fresh-tab', async (context) => {
        await site.reset();
        // What a page reads of the window does not change with the tab
        // (Firefox's fresh tab is a window of its own), so a fresh tab
        // shows a site timing only.
        const first = await probe(context);
        await flow(context, { actions: [{ action: 'goto', url: named('/landing') }] });
        const began = Date.now();
        const page = await go(context, named('/landing'));
        const took = Date.now() - began;
        expect(page).toMatchObject({ status: 200, error: null, final_url: named('/landing') });
        measured('a fresh tab', {
          overhead_ms: took - page.timing.total_ms,
          total_ms: page.timing.total_ms,
        });
        const again = await probe(context);
        expect(again.scopes).toEqual(first.scopes);
        expect(again.environment).toEqual(first.environment);

        // A crawl's pages share the tab the crawl names: its next page is a
        // click on the page it left open. A request that names no tab comes
        // between, and the crawl finds its pages gone: nothing of them is
        // in the tab any more, nothing moves, and the address is typed.
        const articles = secure('/site/articles');
        const from = { from_url: articles, max_backs: 3 };
        expect((await go(context, articles, { tab: 'crawl' })).error).toBeNull();
        const clicked = await go(context, secure('/site/a'), {
          tab: 'crawl',
          behavior: { seed: SEEDS.first, entry: from },
        });
        expect(clicked.error).toBeNull();
        expect(clicked.behavior).toMatchObject({
          clicks: 1,
          entry: { outcome: 'arrived', referer: articles, backs: 0 },
        });
        expect((await go(context, articles, { tab: 'crawl' })).error).toBeNull();
        expect((await go(context, secure('/site/about'))).error).toBeNull();
        const lost = await go(context, secure('/site/b'), {
          tab: 'crawl',
          behavior: { seed: SEEDS.first, entry: from },
        });
        expect(lost.error).toBeNull();
        expect(lost.behavior).toMatchObject({
          clicks: 0,
          keys: 0,
          moves: 0,
          entry: { outcome: 'fell_back', referer: null, backs: null },
        });
        expect(headerOf(await lastRequest('/site/b'), 'referer')).toBeNull();
      });
    });

    it('answers a navigation whose page stops answering within its bound, and serves the next request in a fresh tab (F103)', async () => {
      await withContext('stuck-page', async (context) => {
        const began = Date.now();
        // The page loads, and its script then never yields again: no read
        // of it is ever answered.
        const stuck = await go(context, named('/spin?after=200'), {
          timeout_ms: 15_000,
          // The persona stays on the page past the moment it stops answering.
          behavior: { seed: SEEDS.first, mode: 'still' },
          dwell_ms: 1500,
          capture: { ...NO_CAPTURE, dom: true },
        });
        const took = Date.now() - began;
        expect(stuck.error, JSON.stringify(stuck.error)).toMatchObject({ code: 'timeout' });
        expect(stuck.error?.message).toContain('did not answer a read');
        expect(stuck).toMatchObject({ dom_html: null, title: null });
        // One read waits out the limit; nothing after it waits at all.
        expect(took).toBeLessThan(READ_LIMIT_MS + 15_000);
        measured('a page that stopped answering', { took_ms: took });
        // The tab is given up: the next request is served in a fresh one.
        const next = await go(context, named('/landing'));
        expect(next).toMatchObject({ status: 200, error: null, final_url: named('/landing') });
      });
    });

    it('goes back to an entry with the address of the page it leaves, and knows that it left', async () => {
      // A page that links to itself with a campaign tag, which the
      // document that arrives takes out of its address again: two history
      // entries, one address. The browser kept the first document, so the
      // way back changes no address and asks for nothing; only the page
      // can say that it is another document (F38: the keys used to watch
      // five seconds of that and report that the page was never left).
      for (const human of [false, true]) {
        const how = human ? 'by the keyboard' : 'by the driver';
        await site.reset();
        const run = await withContext(
          `back-same-address-${human ? 'keyboard' : 'driver'}`,
          (context) =>
            flow(context, {
              timeout_ms: 120_000,
              actions: [
                { action: 'goto', url: named('/twice') },
                { action: 'click', selector: '#tagged' },
                { action: 'wait_for', url: '**/twice', timeout_ms: 5000 },
                { action: 'assert', text_contains: 'served 2' },
                { action: 'extract', capture: DOM },
                { action: 'back', human, timeout_ms: 10_000 },
                { action: 'extract', capture: DOM },
              ],
            }),
        );
        expect(
          run.steps.filter((step) => !step.ok),
          how,
        ).toEqual([]);
        const [second, first] = run.steps
          .filter((step) => step.action === 'extract')
          .map((step) => step.capture);
        const fixture = (capture: typeof second) =>
          capture?.headers.find((header) => header.name === 'x-fixture')?.value;
        expect(second, how).toMatchObject({ final_url: named('/twice'), status: 200 });
        expect(fixture(second), how).toBe('twice-2');
        // The page that came back is the first document, as the browser
        // kept it, with the answer it came with and not the one of the
        // page that was left at the same address.
        expect(first, how).toMatchObject({
          final_url: named('/twice'),
          status: 200,
          redirects: [],
          error: null,
        });
        expect(first?.dom_html, how).toContain('<h1 id="view">served 1</h1>');
        expect(fixture(first), how).toBe('twice-1');
        expect(run.steps.find((step) => step.action === 'back')?.duration_ms, how).toBeLessThan(
          3000,
        );
        expect(run.final.result, how).toMatchObject({ final_url: named('/twice'), status: 200 });
        // Nothing went over the wire for the way back.
        expect(
          (await site.requests())
            .map((request) => request.path)
            .filter((asked) => asked.startsWith('/twice')),
          how,
        ).toEqual(['/twice', '/twice?utm_source=fixture']);
      }
    });

    // Whether Chrome brings the page out of its cache here or asks for it
    // again is not asserted: the notes say how often the site was asked. A
    // page out of the cache comes with no answer of its own, and is the case
    // F666 is about.
    it('goes back from the answer to a form at the page’s own address, to that page’s own answer (F666)', async () => {
      await site.reset();
      const url = named('/amount');
      const wanted = {
        ...DOM,
        raw: true,
        xhr: { content_types: ['application/json'], max_bytes: 10_000 },
      };
      const extract = { action: 'extract', capture: wanted } as const;
      // Its data has come by then.
      const rest = { action: 'wait_for', ms: 500 } as const;
      const run = await withContext('back-own-form', (context) =>
        flow(context, {
          timeout_ms: 160_000,
          capture: wanted,
          actions: [
            { action: 'goto', url },
            { action: 'click', selector: '#much' },
            rest,
            extract,
            { action: 'back', timeout_ms: 10_000 },
            rest,
            extract,
            { action: 'click', selector: '#enough' },
            rest,
            extract,
            { action: 'back', human: false, timeout_ms: 10_000 },
            rest,
          ],
        }),
      );
      expect(run.steps.filter((step) => !step.ok)).toEqual([]);
      const captures = run.steps
        .filter((step) => step.action === 'extract')
        .map((step) => step.capture);
      const told = [...captures, run.final.result].map((page) => {
        // What the page says of itself is what its answer has to say too.
        const nth = /<h1 id="answer">answer (\d+)<\/h1>/.exec(page?.dom_html ?? '')?.[1] ?? 'none';
        return {
          status: page?.status,
          how: /<p id="how">(\w+)<\/p>/.exec(page?.dom_html ?? '')?.[1],
          header:
            page?.headers.find((header) => header.name === 'x-fixture')?.value === `amount-${nth}`,
          asked: page?.xhr.map((entry) => entry.url.endsWith(`?amount=${nth}`)),
        };
      });
      measured('a step back to a page at the address it leaves', {
        asked: (await site.requests())
          .filter((request) => request.path === '/amount')
          .map((request) => request.method),
      });
      const own = { header: true, asked: [true] };
      expect(told).toEqual([
        { status: 422, how: 'refused', ...own },
        { status: 200, how: 'asked', ...own },
        { status: 200, how: 'taken', ...own },
        { status: 200, how: 'asked', ...own },
      ]);
      expect(captures[0]?.raw_body?.data).toContain('<p id="how">refused</p>');
      expect(captures[1]?.raw_body?.data).toContain('<p id="how">asked</p>');
    });

    it('keeps the document of a page that only changes its address', async () => {
      const run = await withContext('single-page', (context) =>
        flow(context, {
          behavior: { seed: SEEDS.first },
          timeout_ms: 120_000,
          actions: [
            { action: 'goto', url: named('/spa') },
            // The page gives itself another address and loads nothing.
            { action: 'click', selector: '#push' },
            { action: 'wait_for', url: '/spa/second?view=2', timeout_ms: 5000 },
            { action: 'extract', capture: DOM },
            // Back is the same document again, under its first address.
            { action: 'back', timeout_ms: 10_000 },
            { action: 'wait_for', url: '**/spa', timeout_ms: 5000 },
            { action: 'extract', capture: DOM },
            { action: 'click', selector: '#push' },
            { action: 'back', human: false, timeout_ms: 10_000 },
            { action: 'extract', capture: DOM },
          ],
        }),
      );
      expect(run.steps.filter((step) => !step.ok)).toEqual([]);
      const [second, first, again] = run.steps
        .filter((step) => step.action === 'extract')
        .map((step) => step.capture);
      const own = { status: 200, title: 'Single page', redirects: [], error: null };
      expect(second).toMatchObject({ ...own, final_url: named('/spa/second?view=2') });
      expect(second?.dom_html).toContain('<h1 id="view">second view</h1>');
      for (const capture of [first, again]) {
        expect(capture).toMatchObject({ ...own, final_url: named('/spa') });
        expect(capture?.dom_html).toContain('<h1 id="view">first view</h1>');
      }
      // One document all along: the answer it came with is reported every time.
      for (const capture of [second, first, again]) {
        expect(capture?.headers.find((header) => header.name === 'x-fixture')?.value).toBe('spa');
      }
      for (const step of run.steps.filter((each) => each.action === 'back')) {
        expect(step.duration_ms).toBeLessThan(3000);
      }
    });

    it('tests itself against its own probe, and fails nothing for a page it cannot reach', async () => {
      const result = await withContext('selftest', (context) =>
        context.selftest(
          {
            expected: {
              claimed_os: subject.claimedOs,
              browser_major: subject.browserMajor,
              timezone: 'Europe/Berlin',
              languages: LANGUAGES,
            },
            pages: [
              { id: 'probe', url: secure('/probe/'), kind: 'probe' },
              { id: 'gone', url: 'https://unreachable.kage.test/', kind: 'generic' },
            ],
            timeout_ms: 20_000,
          },
          env,
        ),
      );
      expect(result.findings.filter((finding) => finding.status === 'fail')).toEqual([]);
      expect(result.findings.filter((finding) => finding.status === 'unknown')).toMatchObject([
        { page: 'gone', check: 'page', hard: false },
      ]);
      expect(result).toMatchObject({ passed: true, complete: false });
      expect(result.score).toBeGreaterThanOrEqual(90);
    });

    describe('a consent dialog (F89)', () => {
      /** What a consent page reported, in order, for one run. */
      const consentReports = async (run: string) =>
        (await site.reports()).filter(
          (report) => report['page'] === 'consent' && report['run'] === run,
        );
      /** A human visit that asks the persona to answer a consent dialog as `answer`. */
      const reading = (
        answer: ConsentOptions['answer'] | null,
        change: Partial<BehaviorOptions> = {},
      ): Partial<NavigateRequest> => ({
        tab: 'reading',
        dwell_ms: 600,
        behavior: {
          seed: SEEDS.first,
          scroll_depth: 0.35,
          patience_ms: 20_000,
          dwell: 'fixed',
          wander: false,
          ...(answer === null ? {} : { consent: { ...SHIPPED_CONSENT, answer } }),
          ...change,
        },
      });
      const answered = (platform: string, answer: ConsentOptions['answer'], layer = 1) => ({
        outcome: 'answered',
        platform,
        asked: answer,
        answered: answer,
        layer,
      });
      /** What the hand did on a page: what a site can count of it. */
      const hand = (result: PageResult) => {
        const done = result.behavior;
        return [done?.moves, done?.clicks, done?.keys, done?.typos, done?.wanders];
      };
      const notSeen = (asked: ConsentOptions['answer']) => ({
        outcome: 'not_seen',
        platform: null,
        asked,
        answered: null,
        layer: null,
      });

      /**
       * A first visit answers the dialog before the first turn of the wheel
       * with a click a site takes for a person's, and changes nothing of the
       * page; a second visit in a new context of the same profile is shown
       * none, because the site kept the answer there.
       */
      const answersAndRemembers = async (name: string, platform: string) => {
        await site.reset();
        const first = await withContext(`consent-${name}`, (context) =>
          go(context, named(`/consent/${name}?run=${name}-1`), reading('reject')),
        );
        expect(first.error).toBeNull();
        expect(first.behavior?.consent).toEqual(answered(platform, 'reject'));
        const reports = await consentReports(`${name}-1`);
        expect(reports.filter((report) => 'clicked' in report)).toEqual([
          {
            page: 'consent',
            platform,
            run: `${name}-1`,
            clicked: 'reject',
            trusted: true,
            pointer: 'mouse',
            moves: expect.any(Number) as number,
            // Answered before the first turn of the wheel.
            wheels: 0,
            // Nothing of the document changed but what the page did itself.
            foreign: 0,
          },
        ]);
        const click = reports.find((report) => 'clicked' in report) ?? {};
        expect(click['moves']).toBeGreaterThan(3);
        // The persona read on after it answered.
        expect(first.behavior?.notches).toBeGreaterThan(0);
        expect(first.behavior?.clicks).toBe(1);
        expect(first.behavior?.scroll_reached).toBeGreaterThan(0);
        measured(`the consent dialog of ${name}`, {
          moves: click['moves'],
          behavior_moves: first.behavior?.moves,
        });

        const second = await withContext(`consent-${name}`, (context) =>
          go(context, named(`/consent/${name}?run=${name}-2`), reading('reject')),
        );
        expect(second.error).toBeNull();
        expect(second.behavior?.consent).toEqual(notSeen('reject'));
        expect(second.behavior?.clicks).toBe(0);
        expect(await consentReports(`${name}-2`)).toEqual([
          { page: 'consent', platform, run: `${name}-2`, shown: false },
        ]);
        // The visit after the answer sends what a visit that asks nothing
        // sends: the platform's loader is still on the page, and the
        // shipped file waits for no dialog it announces.
        const third = await withContext(`consent-${name}`, (context) =>
          go(context, named(`/consent/${name}?run=${name}-3`), reading(null)),
        );
        expect(third.behavior?.consent).toBeNull();
        expect(hand(second)).toEqual(hand(third));
      };

      it('answers a OneTrust banner and the fallback by visible text, and the next visit sees neither', async () => {
        await answersAndRemembers('onetrust', 'onetrust');
        // The page's own button that says the same words is no consent's:
        // only the dialog's was clicked (above, `clicked: reject` once).
        await answersAndRemembers('text', 'text');
      });

      it('answers a Didomi modal and a Usercentrics banner in a shadow root, and the next visit sees neither', async () => {
        await answersAndRemembers('didomi', 'didomi');
        await answersAndRemembers('usercentrics', 'usercentrics');
      });

      it('names where an answer sent the tab like any document, and not what it only wrote (F53)', async () => {
        const page = (query: string, next: string) =>
          named(`/consent/text?${query}=${encodeURIComponent(next)}`);
        const visit = (name: string, url: string, change: Partial<NavigateRequest> = {}) =>
          withContext(`consent-${name}`, (context) =>
            go(context, url, { ...reading('reject'), ...change }),
          );
        // The site sends the reader on once the answer is given, by a
        // redirect: each address was asked for.
        const hop = named(`/guard/redirect?to=${encodeURIComponent(named('/landing'))}`);
        const left = page('leaves', hop);
        // An address the answer led to that never answers.
        const slow = named('/slow?ms=60000&consent');
        const stuck = page('leaves', slow);
        const written = page('writes', '/consent/none?written');
        const [on, silent, wrote] = [
          await visit('leaves', left, { dwell_ms: 2500 }),
          await visit('silent', stuck, { dwell_ms: 1500 }),
          await visit('writes', written),
        ];
        for (const result of [on, silent, wrote]) {
          expect(result.behavior?.consent?.answered, JSON.stringify(result.behavior)).toBe(
            'reject',
          );
          expect(result.documents_truncated).toBe(false);
        }
        expect(on).toMatchObject({ final_url: named('/landing'), unanswered_url: null });
        expect(on.documents).toEqual([left, hop, named('/landing')]);
        expect(silent).toMatchObject({ unanswered_url: slow, documents_unanswered: [1] });
        // Chrome reads nothing of a page that waits for the next one.
        expect([
          [stuck, slow],
          [stuck, slow, stuck],
        ]).toContainEqual(silent.documents);
        expect(wrote.final_url).toBe(named('/consent/none?written'));
        expect(wrote.documents).toEqual([written]);
      });

      it('looks at a tab the answer opened as at one a flow’s page opened, and reads and prints its own page (F338)', async () => {
        const [shortest, longest] = HUMAN_BOUNDS.emptyTabMs;
        // Each in a persona of its own: one that answered is not asked again.
        for (const [run, to] of [
          ['opens', '/held'],
          ['opens-answered', '/held?ms=300'],
        ] as const) {
          await withContext(`consent-${run}`, async (context) => {
            await site.reset();
            const own = context as unknown as Fronts;
            const front = own.front.bind(own);
            const fronts: { at: number; tabs: number }[] = [];
            const spy = vi.spyOn(own, 'front').mockImplementation(async () => {
              const at = Date.now();
              fronts.push({ at, tabs: (await tabsOf(context)).length });
              await front();
            });
            const page = named(`/consent/text?turns&run=${run}&opens=${encodeURIComponent(to)}`);
            const result = await go(context, page, {
              ...reading('reject'),
              capture: { ...NO_CAPTURE, pdf: {} },
            });
            spy.mockRestore();
            const which = JSON.stringify([to, fronts, result.error, result.behavior]);
            expect(result, which).toMatchObject({ error: null, final_url: page });
            expect(result.behavior?.consent, which).toEqual(answered('text', 'reject'));
            expect(result.pdf, which).not.toBeNull();
            const opened = (await site.requests()).find((asked) => asked.path.startsWith('/held'));
            const away = (fronts[0]?.at ?? Number.NaN) - (opened?.at ?? 0);
            const turned = (await consentReports(run)).filter((report) => 'turned' in report);
            measured('a tab the answer to a consent dialog opened', { to, away, fronts, turned });
            // The tab is there until the persona goes back, and gone by the end.
            expect(fronts[0]?.tabs, which).toBe(2);
            expect(await tabsOf(context)).toEqual([page]);
            // A tab that shows its page is looked at as long as an empty one (F533).
            expect(away).toBeGreaterThanOrEqual(shortest - 100);
            expect(away).toBeLessThan(longest + 200);
            if (to === '/held') {
              expect(fronts).toHaveLength(1);
              // As a flow's page hears of such a tab (F280, F282), but for the
              // button, which had the focus and went with its dialog.
              const shown = 'visibilitychange';
              expect(turned[0]?.['told']).toEqual(
                subject.name === 'firefox'
                  ? ['focus', 'blur', 'blur', shown, shown, 'focus', 'focus']
                  : ['focus', 'blur'],
              );
            }
            // The wheel turns the page, and only once the persona is back at it.
            expect(turned).toHaveLength(1);
            expect(result.behavior?.scroll_reached ?? 0, which).toBeGreaterThan(0.2);
            expect(context.worn ?? null).toBeNull();
          });
        }
      });

      it('comes to a page that loads again on the answer as to any page, before the wheel turns (F339)', async () => {
        // At once, and after the persona began to read the page it answered on.
        for (const [name, reloads] of [
          ['reloads', 0],
          ['reloads-late', 1200],
        ] as const) {
          await withContext(`consent-${name}`, async (context) => {
            await site.reset();
            const page = named(`/consent/text?turns&run=${name}&reloads=${String(reloads)}`);
            const result = await go(context, page, reading('reject'));
            const which = JSON.stringify([result.error, result.behavior]);
            expect(result, which).toMatchObject({ error: null, final_url: page });
            expect(result.behavior?.consent, which).toEqual(answered('text', 'reject'));
            const reports = await consentReports(name);
            const loads = reports.filter((report) => 'shown' in report);
            expect(loads.map((report) => report['shown'])).toEqual([true, false]);
            // The first turn of the wheel on the document that came.
            const turned = reports
              .slice(reports.indexOf(loads[1] ?? {}))
              .filter((report) => 'turned' in report);
            measured('the first turn of the wheel on a page loaded again', { name, turned });
            if (reloads > 0 && turned.length === 0) {
              // It went away under a look of the reading: the hand's work ends (F192).
              return;
            }
            // The mouse travelled over it first: a browser's own move after a load is one.
            expect(Number(turned[0]?.['moves']), which).toBeGreaterThan(5);
          });
        }
        // As on a page with no dialog.
        await withContext('consent-reloads', async (context) => {
          await go(context, named('/consent/none?turns&run=plain'), reading('reject'));
          const turned = (await consentReports('plain')).filter((report) => 'turned' in report);
          measured('the first turn of the wheel on a page with no dialog', { turned });
          expect(Number(turned[0]?.['moves'])).toBeGreaterThan(5);
        });
      });

      it('goes on with its page as it was where the answer starts a download (F375)', async () => {
        const later = encodeURIComponent('/download?late=700');
        for (const [name, to] of [
          ['closes', null],
          ['file', '/download'],
          ['file-late', '/download?late=700'],
          ['file-long', '/download?endless'],
          ['file-sent-on', `/redirect/status?to=${later}`],
        ] as const) {
          await withContext(`consent-${name}`, async (context) => {
            await site.reset();
            const leaves = to === null ? '' : `&leaves=${encodeURIComponent(to)}`;
            const page = named(`/consent/text?turns&run=${name}${leaves}`);
            const result = await go(context, page, reading('reject'));
            const which = JSON.stringify([name, result.error, result.behavior]);
            expect(result, which).toMatchObject({ error: null, final_url: page });
            expect(result.behavior?.consent, which).toEqual(answered('text', 'reject'));
            const reports = await consentReports(name);
            const click = reports.find((report) => 'clicked' in report);
            const turned = reports.filter((report) => 'turned' in report);
            const moves = Number(turned[0]?.['moves']) - Number(click?.['moves']);
            measured('the first turn of the wheel after an answer', { name, moves, turned });
            // The mouse rests where it clicked: nothing came to go over.
            expect(turned, which).toHaveLength(1);
            expect(moves, which).toBeLessThan(5);
          });
        }
      });

      it('accepts where asked, on the first layer only, and answers a dialog that shows late', async () => {
        await site.reset();
        await withContext('consent-other', async (context) => {
          const accepted = await go(
            context,
            named('/consent/didomi?run=accept'),
            reading('accept'),
          );
          expect(accepted.behavior?.consent).toEqual(answered('didomi', 'accept'));
          expect(
            (await consentReports('accept')).filter((report) => 'clicked' in report),
          ).toMatchObject([{ clicked: 'accept', trusted: true }]);

          // A platform whose loader is on the page and whose banner comes
          // 1.2 s after `load`: with a look of 8 s (the shipped file looks
          // for none) the persona waits for it, and answers it before the
          // first turn of the wheel.
          const late = await go(
            context,
            named('/consent/onetrust?run=late&late=1200'),
            reading('reject', {
              consent: { ...SHIPPED_CONSENT, answer: 'reject', look_ms: 8000 },
            }),
          );
          expect(late.behavior?.consent).toEqual(answered('onetrust', 'reject'));
          expect(
            (await consentReports('late')).filter((report) => 'clicked' in report),
          ).toMatchObject([{ clicked: 'reject', trusted: true, wheels: 0, foreign: 0 }]);
        });
        // A banner whose refusal is on its second layer, asked to accept:
        // the persona accepts on the first, and opens nothing. (A context
        // of its own: OneTrust keeps an answer for the whole site.)
        await withContext('consent-accept-first', async (context) => {
          const accepting = await go(
            context,
            named('/consent/settings-only?run=settings-accept'),
            reading('accept'),
          );
          expect(accepting.behavior?.consent).toEqual(answered('onetrust', 'accept'));
          expect(
            (await consentReports('settings-accept')).filter((report) => 'clicked' in report),
          ).toMatchObject([{ clicked: 'accept' }]);

          // A page read without scrolling is answered all the same, before
          // the dwell: no turn of the wheel would ask.
          const unscrolled = await go(
            context,
            named('/consent/usercentrics?run=unscrolled'),
            reading('reject', { scroll_depth: 0 }),
          );
          expect(unscrolled.behavior?.consent).toEqual(answered('usercentrics', 'reject'));
          expect(unscrolled.behavior?.notches).toBe(0);
          expect(
            (await consentReports('unscrolled')).filter((report) => 'clicked' in report),
          ).toMatchObject([{ clicked: 'reject', trusted: true, wheels: 0, foreign: 0 }]);
        });
      });

      describe('a first layer with no refusal: the settings layer (owner, 2026-12-21)', () => {
        /** The clicks a page saw, by what they were on. */
        const clicks = async (run: string) =>
          (await consentReports(run))
            .filter((report) => 'clicked' in report)
            .map((report) => ({
              clicked: report['clicked'],
              trusted: report['trusted'],
              pointer: report['pointer'],
              wheels: report['wheels'],
              foreign: report['foreign'],
            }));
        const press = (clicked: string) => ({
          clicked,
          trusted: true,
          pointer: 'mouse',
          // Before the first turn of the wheel, and nothing of the page changed.
          wheels: 0,
          foreign: 0,
        });
        const toggled = async (run: string) =>
          (await consentReports(run)).filter((report) => 'toggled' in report);

        it('opens the settings by hand and clicks their "Reject All", and the next visit sees none', async () => {
          await site.reset();
          await withContext('consent-layer-reject', async (context) => {
            const first = await go(
              context,
              named('/consent/settings-only?layer=reject&run=layer-reject'),
              reading('reject'),
            );
            expect(first.error).toBeNull();
            expect(first.behavior?.consent).toEqual(answered('onetrust', 'reject', 2));
            expect(first.behavior?.clicks).toBe(2);
            expect(first.behavior?.notches).toBeGreaterThan(0);
            expect(await clicks('layer-reject')).toEqual([press('settings'), press('reject')]);
            expect(await toggled('layer-reject')).toEqual([]);
            const second = await go(
              context,
              named('/consent/settings-only?layer=reject&run=layer-reject-2'),
              reading('reject'),
            );
            expect(second.behavior?.consent).toEqual(notSeen('reject'));
            expect(second.behavior?.clicks).toBe(0);
          });
        });

        it('saves a layer with no refusal whose choices are all off, and turns none', async () => {
          await site.reset();
          await withContext('consent-layer-save', async (context) => {
            const first = await go(
              context,
              named('/consent/settings-only?layer=save&run=layer-save'),
              reading('reject'),
            );
            expect(first.behavior?.consent).toEqual(answered('onetrust', 'reject', 2));
            expect(first.behavior?.clicks).toBe(2);
            expect(await clicks('layer-save')).toEqual([press('settings'), press('save')]);
            expect(await toggled('layer-save')).toEqual([]);
            const second = await go(
              context,
              named('/consent/settings-only?layer=save&run=layer-save-2'),
              reading('reject'),
            );
            expect(second.behavior?.consent).toEqual(notSeen('reject'));
          });
        });

        it('saves the settings of a dialog of no platform only where every choice of its box reads off', async () => {
          await site.reset();
          await withContext('consent-text-save', async (context) => {
            const saved = await go(
              context,
              named('/consent/text-settings?layer=save&run=text-save'),
              reading('reject'),
            );
            expect(saved.behavior?.consent).toEqual(answered('text', 'reject', 2));
            expect(await clicks('text-save')).toEqual([press('settings'), press('save')]);
            expect(await toggled('text-save')).toEqual([]);
          });
          await withContext('consent-text-on', async (context) => {
            // A switch that reads on; a choice on with an "Ablehnen" of its
            // own; two with an "Alle ablehnen" each: one click to open,
            // none to save, and none on what refuses one purpose only.
            for (const layer of ['on', 'each', 'twice']) {
              const run = `text-${layer}`;
              const left = await go(
                context,
                named(`/consent/text-settings?layer=${layer}&run=${run}`),
                reading('reject'),
              );
              expect(left.behavior?.consent, layer).toEqual({
                outcome: 'no_control',
                platform: 'text',
                asked: 'reject',
                answered: null,
                layer: 2,
              });
              expect(await clicks(run), layer).toEqual([press('settings')]);
              expect(await toggled(run), layer).toEqual([]);
            }
          });
        });

        it('leaves a layer whose save would keep a choice on, and one with neither control', async () => {
          await site.reset();
          await withContext('consent-layer-left', async (context) => {
            // (`extra`: a switch the recogniser does not name reads on.)
            for (const layer of ['on', 'extra', 'none']) {
              const run = `layer-${layer}`;
              const left = await go(
                context,
                named(`/consent/settings-only?layer=${layer}&run=${run}`),
                reading('reject'),
              );
              expect(left.error, layer).toBeNull();
              expect(left.behavior?.consent, layer).toEqual({
                outcome: 'no_control',
                platform: 'onetrust',
                asked: 'reject',
                answered: null,
                layer: 2,
              });
              // The click that opened the settings, and none on them; no
              // choice was turned, and the persona read on.
              expect(left.behavior?.clicks, layer).toBe(1);
              expect(await clicks(run), layer).toEqual([press('settings')]);
              expect(await toggled(run), layer).toEqual([]);
              expect(left.behavior?.notches, layer).toBeGreaterThan(0);
            }
          });
        });
      });

      it('answers a cookie notice further down the page once it is in view, after the last turn of the wheel too, and takes no settings link for a dialog', async () => {
        await site.reset();
        await withContext('consent-footer', async (context) => {
          // Never scrolled to, never seen: the persona does not scroll to a
          // notice further down to answer it.
          const still = await go(
            context,
            named('/consent/footer?run=footer-still'),
            reading('reject', { scroll_depth: 0 }),
          );
          expect(still.behavior?.consent).toEqual(notSeen('reject'));
          expect(still.behavior?.clicks).toBe(0);
          expect(
            (await consentReports('footer-still')).filter((report) => 'clicked' in report),
          ).toEqual([]);
          // Seen only once scrolled to: answered between two turns of the
          // wheel, not by a scroll to it before reading.
          const footer = await go(
            context,
            named('/consent/footer?run=footer'),
            reading('reject', { scroll_depth: 0.6, patience_ms: 30_000 }),
          );
          expect(footer.behavior?.consent).toEqual(answered('text', 'reject'));
          const click = (await consentReports('footer')).find((report) => 'clicked' in report);
          expect(click).toMatchObject({ clicked: 'reject', trusted: true, foreign: 0 });
          expect(click?.['wheels']).toBeGreaterThan(0);
          // A site's way back to its settings, with no refusal or
          // acceptance beside it, is no dialog: nothing is clicked.
          const again = await go(
            context,
            named('/consent/footer?settings-only=1&run=footer-again'),
            reading('reject', { scroll_depth: 0.6, patience_ms: 30_000 }),
          );
          expect(again.behavior?.consent).toEqual(notSeen('reject'));
          expect(again.behavior?.clicks).toBe(0);
          expect(
            (await consentReports('footer-again')).filter((report) => 'clicked' in report),
          ).toEqual([]);
        });
        await withContext('consent-footer-last', async (context) => {
          // A notice that the last turn of the wheel brings: looked at once
          // more after it, before the persona rests on the page.
          const last = await go(
            context,
            named('/consent/footer?at=0.2&run=footer-last'),
            reading('reject', { scroll_depth: 0.2, patience_ms: 60_000 }),
          );
          expect(last.behavior?.scroll_ended_by).toBe('depth');
          expect(last.behavior?.consent).toEqual(answered('text', 'reject'));
          const pressed = (await consentReports('footer-last')).filter(
            (report) => 'clicked' in report,
          );
          expect(pressed).toMatchObject([{ clicked: 'reject', trusted: true, foreign: 0 }]);
          expect(pressed[0]?.['wheels']).toBeGreaterThan(0);
        });
      });

      it("opens no settings that are not the dialog's own, and waits for controls still to be drawn", async () => {
        await site.reset();
        await withContext('consent-elsewhere', async (context) => {
          // The dialog only accepts; a settings link of the page, in a box
          // with a cookie's name, is not the way to refuse it.
          const left = await go(
            context,
            named('/consent/accept-only?run=elsewhere'),
            reading('reject'),
          );
          expect(left.behavior?.consent).toEqual({
            outcome: 'no_control',
            platform: 'text',
            asked: 'reject',
            answered: null,
            layer: 1,
          });
          expect(left.behavior?.clicks).toBe(0);
          expect(left.behavior?.notches).toBeGreaterThan(0);
          expect(
            (await consentReports('elsewhere')).filter((report) => 'clicked' in report),
          ).toEqual([]);
          // A banner that shows before its buttons do is looked at again.
          const drawn = await go(
            context,
            named('/consent/onetrust?controls=wheel&run=drawn'),
            reading('reject'),
          );
          expect(drawn.behavior?.consent).toEqual(answered('onetrust', 'reject'));
          const pressed = (await consentReports('drawn')).filter((report) => 'clicked' in report);
          expect(pressed).toMatchObject([{ clicked: 'reject', trusted: true, foreign: 0 }]);
          expect(pressed[0]?.['wheels']).toBeGreaterThan(0);
        });
      });

      it('answers a dialog of no platform that shows after the scrolling began', async () => {
        await site.reset();
        await withContext('consent-later', async (context) => {
          // No marker tells the persona to wait: it reads, and answers
          // the box between two turns of the wheel once it shows.
          const result = await go(
            context,
            named('/consent/text?run=later&on=wheel'),
            reading('reject', { scroll_depth: 0.9 }),
          );
          expect(result.behavior?.consent).toEqual(answered('text', 'reject'));
          const click = (await consentReports('later')).find((report) => 'clicked' in report);
          expect(click).toMatchObject({ clicked: 'reject', trusted: true, foreign: 0 });
          expect(click?.['wheels']).toBeGreaterThan(0);
        });
      });

      it('presses a refusal of one word only where the dialog says what it refuses (F332)', async () => {
        await site.reset();
        await withContext('consent-named', async (context) => {
          const left = { ...notSeen('reject'), outcome: 'no_control', platform: 'text', layer: 1 };
          for (const [box, report, clicks] of [
            ['club', left, []],
            ['terms', left, []],
            ['word', answered('text', 'reject'), ['word Decline']],
            ['both', answered('text', 'reject'), ['all Reject all']],
            ['beside', answered('text', 'reject'), ['all Reject all']],
          ] as const) {
            const visit = await go(
              context,
              named(`/consent/named?box=${box}&run=named-${box}`),
              reading('reject'),
            );
            expect(visit.behavior?.consent, box).toEqual(report);
            const seen = await consentReports(`named-${box}`);
            expect(
              seen.flatMap((each) => ('clicked' in each ? [each['clicked']] : [])),
              box,
            ).toEqual(clicks);
          }
        });
      });

      it('answers as the site a visit ends at says, whatever site was asked for (F313)', async () => {
        await site.reset();
        const landing = (run: string) => named(`/consent/didomi?run=${run}`);
        const asking = (answer: ConsentOptions['answer']): Partial<NavigateRequest> =>
          reading('reject', {
            consent: {
              ...SHIPPED_CONSENT,
              answer: 'reject',
              sites: [{ domain: 'kage.test', answer }],
            },
          });
        const clicks = async (run: string) =>
          (await consentReports(run)).flatMap((report) =>
            'clicked' in report ? [report['clicked']] : [],
          );
        const ways = {
          'an answer': (to: string) => secure(`/redirect/status?to=${encodeURIComponent(to)}`),
          'a client redirect': (to: string) => secure(`/guard/meta?to=${encodeURIComponent(to)}`),
        };
        for (const [way, from] of Object.entries(ways)) {
          const name = way.replaceAll(' ', '-');
          for (const answer of ['accept', 'leave'] as const) {
            const run = `${name}-${answer}`;
            await withContext(`consent-${run}`, async (context) => {
              const visit = await go(context, from(landing(run)), {
                ...asking(answer),
                // The page that sends the tab on is not the one to read.
                wait: { until: 'load', selector: '#didomi-popup' },
              });
              expect(visit.final_url, run).toBe(landing(run));
              expect(visit.behavior?.consent, run).toEqual(
                answer === 'accept' ? answered('didomi', 'accept') : null,
              );
              expect(await clicks(run), run).toEqual(answer === 'accept' ? ['accept'] : []);
            });
          }
        }
      });

      it('leaves a page with no dialog as it was: the same hand, and a report that saw none', async () => {
        await site.reset();
        const visit = (answer: ConsentOptions['answer'] | null, run: string) =>
          withContext('consent-none', (context) =>
            go(context, named(`/consent/none?run=${run}`), reading(answer)),
          );
        const without = await visit(null, 'without');
        const asked = await visit('reject', 'asked');
        expect(without.behavior?.consent).toBeNull();
        expect(asked.behavior?.consent).toEqual(notSeen('reject'));
        // The hand did what it does without the question: the same
        // movements, no click, no key. (Where the pointer starts and how
        // far a flick moves the page are the browser's, so the replay draw
        // for draw is the unit tests'.)
        expect(hand(asked)).toEqual(hand(without));
        expect(asked.behavior?.clicks).toBe(0);
        expect(asked.behavior?.notches).toBeGreaterThan(0);
        expect(await consentReports('asked')).toEqual([
          { page: 'consent', platform: 'none', run: 'asked', shown: false },
        ]);
      });

      it('refuses to answer in a still visit, which sends no input', async () => {
        await withContext('consent-still', async (context) => {
          await expect(
            go(context, named('/consent/onetrust?run=still'), {
              behavior: {
                seed: SEEDS.first,
                mode: 'still',
                consent: { ...SHIPPED_CONSENT, answer: 'reject' },
              },
            }),
          ).rejects.toMatchObject({ code: 'invalid_request' });
        });
      });
    });

    it('refuses what is not its own, and closes every context when it closes', async () => {
      const foreign = { ...persona, engine: subject.name === 'firefox' ? 'chromium' : 'firefox' };
      await expect(
        engine.openContext(openRequest(foreign as FingerprintDocument, 'x1')),
      ).rejects.toMatchObject({
        code: 'invalid_request',
      });
      await expect(
        engine.openContext(
          openRequest(persona, 'x2', { screen: { ...persona.native.screen, width: 1024 } }),
        ),
      ).rejects.toMatchObject({ code: 'invalid_request' });
      await expect(
        engine.generatePersona({
          seed: SEEDS.first,
          claimed_os: subject.claimedOs,
          languages: LANGUAGES,
          generator: GENERATOR[subject.name],
          browser_major: subject.browserMajor + 1,
        }),
      ).rejects.toMatchObject({ code: 'browser_major_mismatch' });

      const context = await engine.openContext(openRequest(persona, 'closing'));
      await engine.close();
      await context.close();
      // A closed context answers like a page that went away.
      expect((await go(context, named('/landing'))).error).toMatchObject({ code: 'aborted' });
    });
  });
}

function never(): never {
  throw new Error('the list was empty');
}
