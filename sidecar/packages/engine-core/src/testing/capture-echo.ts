import { writeFileSync } from 'node:fs';
import { mkdtemp } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type {
  ClaimedOs,
  EngineName,
  FlowEvent,
  NavigateRequest,
  PageResult,
  ScreenConstraints,
} from '@kage/contract';

import { ArtifactWriter } from '../artifacts.js';
import { silentLog, type Engine, type EngineOptions } from '../engine.js';
import type { FingerprintDocument } from '../fingerprint.js';

import { startTestProxy } from './test-proxy.js';

/** One request as the fingerprint echo saw it. */
export interface CapturedRequest {
  readonly method: string;
  readonly http_version: string;
  /** Header lines in wire order, as the browser spelled them. */
  readonly headers: readonly (readonly [string, string])[];
}

/**
 * What an engine's real browser showed the fingerprint echo: the file
 * `tests/fixtures/fingerprints/browser/<engine>-<major>.json`
 * (`kage_http::selftest::BrowserCapture`).
 */
export interface EchoCapture {
  readonly engine: EngineName;
  readonly browser_version: string;
  /** The system the capturing persona claimed. */
  readonly os: ClaimedOs;
  /** The day of the capture, `YYYY-MM-DD`. */
  readonly recorded: string;
  readonly ja4: string;
  readonly ja4_r: string;
  /**
   * The lists of the typed navigation's `ClientHello` in the order sent,
   * GREASE left out (`kage_http::selftest::CapturedTls`): JA4 sorts the
   * ciphers and the extensions away.
   */
  readonly tls: CapturedTls;
  readonly akamai: string;
  /**
   * The priority fields of the typed navigation's `HEADERS` frame, as
   * `stream:exclusive:dependency:weight`; absent for a frame without them.
   */
  readonly headers_priority?: string;
  /** Header names of a typed navigation over HTTP/2, in wire order. */
  readonly headers: readonly string[];
  readonly requests: Readonly<Record<string, CapturedRequest>>;
}

/** Lists of a `ClientHello` in the order sent, in hex, without GREASE. */
export interface CapturedTls {
  readonly ciphers: readonly string[];
  readonly extensions: readonly string[];
  readonly groups: readonly string[];
  readonly signature_algorithms: readonly string[];
  /** The groups of the key shares, without the keys. */
  readonly key_shares: readonly string[];
  /** The ALPN protocols. */
  readonly alpn: readonly string[];
  /**
   * Bodies of the extensions whose content does not change between
   * connections, in hex, by type (`kage_http::echo::clienthello::STABLE_BODIES`).
   */
  readonly extension_bodies: Readonly<Record<string, string>>;
  /** The GREASE `encrypted_client_hello`'s key derivation function and lengths. */
  readonly ech?: CapturedEch;
}

/** The shape of a GREASE `encrypted_client_hello` (`kage_http::selftest::CapturedEch`). */
export interface CapturedEch {
  readonly kdf: string;
  readonly enc_len: number;
  readonly payload_len: number;
}

/** The outer `encrypted_client_hello` as the echo reports it. */
export interface ObservedEch extends CapturedEch {
  readonly aead: string;
  readonly config_id: number;
}

/** The `ClientHello` as the echo reports it, as far as a capture keeps it. */
export interface ObservedTls extends Omit<CapturedTls, 'ech'> {
  readonly ech?: ObservedEch | null;
}

/** The engine whose browser is captured. */
export interface CaptureSubject {
  readonly engine: EngineName;
  /** The system the capturing persona claims: what the engine's personas claim in production. */
  readonly claimedOs: ClaimedOs;
  /** Bounds of the persona's screen; the capture does not depend on it. */
  readonly screen: ScreenConstraints;
  createEngine(options: EngineOptions): Promise<Engine>;
  /**
   * Makes the persona's browser trust one more certificate authority, the
   * way a person adds one, before the browser first starts. No flag that
   * weakens certificate checks is involved.
   *
   * @param profileDir the persona's profile directory on disk.
   */
  trust(profileDir: string, caFile: string): Promise<void>;
}

/** Where the echo runs and how the browser comes to trust it. */
export interface CaptureOptions {
  /** The DNS name in the echo's certificate. A name, never an address: JA4 records whether one was sent. */
  readonly echoHost: string;
  /** The port on loopback the echo listens on. */
  readonly echoPort: number;
  /** PEM file of the authority that signed the echo's certificate. */
  readonly caFile: string;
  /** The day to record; default today in UTC. */
  readonly recorded?: string;
}

/** An answer of `kage echo serve`, as far as the capture reads it. */
interface Observation {
  readonly method: string;
  readonly http_version: string;
  readonly tls: ObservedTls & { readonly ja4: string; readonly ja4_r: string };
  readonly http2?: {
    readonly akamai: string;
    readonly headers_priority: string | null;
    readonly headers: [string, string][];
  } | null;
  readonly http1?: { readonly headers: [string, string][] } | null;
}

const SEED = 'ca97c2e04f1b3d5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2';
const DONE = '#kage-echo-capture[data-done]';
/** The same page as the answer to one of its forms. */
const SUBMITTED = '#kage-echo-capture[data-done="POST"]';

/** Whether a hex value is a GREASE placeholder (RFC 8701): `0a0a`, `1a1a`, … `fafa`. */
export const isGrease = (hex: string): boolean => /^([0-9a-f])a\1a$/i.test(hex);

/**
 * The lists of a `ClientHello` as sent, GREASE left out, the bodies that do
 * not change between connections, and what of its GREASE
 * `encrypted_client_hello` is not random per connection.
 */
export const capturedTls = (tls: ObservedTls): CapturedTls => {
  const kept = (values: readonly string[]) => values.filter((value) => !isGrease(value));
  return {
    ciphers: kept(tls.ciphers),
    extensions: kept(tls.extensions),
    groups: kept(tls.groups),
    signature_algorithms: kept(tls.signature_algorithms),
    key_shares: kept(tls.key_shares),
    alpn: [...tls.alpn],
    extension_bodies: { ...tls.extension_bodies },
    ...(tls.ech == null
      ? {}
      : {
          ech: { kdf: tls.ech.kdf, enc_len: tls.ech.enc_len, payload_len: tls.ech.payload_len },
        }),
  };
};

const request = (observation: Observation): CapturedRequest => ({
  method: observation.method,
  http_version: observation.http_version,
  headers: observation.http2?.headers ?? observation.http1?.headers ?? [],
});

function published(result: PageResult): Record<string, Observation | null> {
  const json =
    /<script type="application\/json" id="kage-echo-capture"[^>]*>([\s\S]*?)<\/script>/.exec(
      result.dom_html ?? '',
    )?.[1];
  if (result.error !== null || json === undefined) {
    throw new Error(
      `the echo's capture page did not publish: ${result.error?.message ?? 'no capture element in the document'}`,
    );
  }
  return JSON.parse(json) as Record<string, Observation | null>;
}

/**
 * Points an engine's real browser at the in-repo fingerprint echo, the way
 * a persona context runs in production (same launch, through an
 * authenticated proxy), and records what the echo saw: the TLS and HTTP/2
 * fingerprints and the headers of a typed navigation, `fetch()`, a JSON
 * POST, `XMLHttpRequest`, a navigation over HTTP/1.1 and a navigation that
 * followed a link (follow-ups F5 and F12 of docs/02-plan.md); and, over
 * HTTP/2 and HTTP/1.1, the POST of a script without a body and of a form with
 * and without a field (F663).
 *
 * @throws when the browser cannot reach or trust the echo.
 */
export async function captureEcho(
  subject: CaptureSubject,
  options: CaptureOptions,
): Promise<EchoCapture> {
  const origin = `https://${options.echoHost}:${options.echoPort}`;
  const http1 = `https://h1.${options.echoHost}:${options.echoPort}`;
  // The only thing the test proxy relays is the echo, by its names.
  const proxy = await startTestProxy({
    httpPort: 1,
    tunnels: {
      [`${options.echoHost}:${options.echoPort}`]: options.echoPort,
      [`h1.${options.echoHost}:${options.echoPort}`]: options.echoPort,
    },
  });
  const root = await mkdtemp(path.join(tmpdir(), 'kage-capture-'));
  const engine = await subject.createEngine({
    personasDir: path.join(root, 'personas'),
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
  });
  try {
    const { fingerprint } = await engine.generatePersona({
      seed: SEED,
      claimed_os: subject.claimedOs,
      languages: ['en-US', 'en'],
      generator: subject.engine === 'firefox' ? 'camoufox-js' : null,
      screen: subject.screen,
    });
    const document = fingerprint as FingerprintDocument;
    await subject.trust(path.join(root, 'personas', 'capture'), options.caFile);
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-00000000cafe',
      fingerprint: document,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'en-US',
      languages: ['en-US', 'en'],
      timezone: 'UTC',
      geolocation: null,
      screen: document.native.screen,
      profile_dir: 'capture',
    });
    const env = {
      artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
      defaultArtifactPrefix: 'capture',
    };
    const navigate = (url: string, change: Partial<NavigateRequest> = {}) =>
      context.navigate(
        {
          url,
          wait: { until: 'load' },
          capture: { dom: true, raw: true, xhr: null, console: false, screenshot: null, pdf: null },
          timeout_ms: 30_000,
          ...change,
        },
        env,
      );
    // What the form `id` of the capture page at `from` sends: the page is
    // opened, its button clicked, and the answer read.
    const submitted = async (from: string, id: string): Promise<Observation | null> => {
      let final: Extract<FlowEvent, { type: 'final' }> | undefined;
      await context.flow(
        {
          actions: [
            { action: 'goto', url: from },
            { action: 'wait_for', selector: DONE },
            { action: 'click', selector: `#${id} button`, human: false },
            { action: 'wait_for', selector: SUBMITTED },
          ],
          capture: {
            dom: true,
            raw: false,
            xhr: null,
            console: false,
            screenshot: null,
            pdf: null,
          },
          timeout_ms: 60_000,
        },
        env,
        (event) => {
          if (event.type === 'final') {
            final = event;
          }
        },
      );
      if (final?.ok !== true) {
        throw new Error(`the form ${id} of ${from} was not submitted`);
      }
      return published(final.result)['navigation'] ?? null;
    };
    try {
      // The first request of a fresh browser: a typed navigation, with the
      // page's own fetch() and XMLHttpRequest calls after it.
      const typed = published(
        await navigate(`${origin}/browser`, { wait: { until: 'load', selector: DONE } }),
      );
      const plain = await navigate(`${http1}/`);
      if (plain.error !== null || plain.raw_body === null) {
        throw new Error(
          `the echo's HTTP/1.1 name did not answer: ${plain.error?.message ?? 'no body'}`,
        );
      }
      const overHttp1 = JSON.parse(plain.raw_body.data) as Observation;
      // A navigation that follows a link: the capture page has one, and the
      // behavior engine clicks it. What the echo answers is what it saw.
      const tab = 'capture';
      const from = `${origin}/browser`;
      await navigate(from, { tab, wait: { until: 'load', selector: DONE } });
      const followed = await navigate(`${origin}/followed`, {
        tab,
        behavior: { seed: SEED, entry: { from_url: from, max_backs: 0 } },
      });
      if (followed.error !== null || followed.raw_body === null) {
        throw new Error(
          `the link of the capture page was not followed: ${followed.error?.message ?? followed.behavior?.entry?.outcome ?? 'no body'}`,
        );
      }
      const viaLink = JSON.parse(followed.raw_body.data) as Observation;

      // The same page over HTTP/1.1, for what its script sends without a body.
      const typedHttp1 = published(
        await navigate(`${http1}/browser`, { wait: { until: 'load', selector: DONE } }),
      );
      const forms: [string, Observation | null][] = [];
      for (const [base, suffix] of [
        [origin, ''],
        [http1, '_http1'],
      ] as const) {
        for (const what of ['empty', 'field']) {
          forms.push([
            `form_post_${what}${suffix}`,
            await submitted(`${base}/browser`, `kage-form-${what}`),
          ]);
        }
      }

      const navigation = typed['navigation'];
      if (navigation?.http2 == null) {
        throw new Error('the typed navigation did not arrive over HTTP/2');
      }
      const requests: Record<string, CapturedRequest> = { navigation: request(navigation) };
      for (const [name, observation] of [
        ['fetch_get', typed['fetch_get']],
        ['fetch_post_json', typed['fetch_post_json']],
        ['xhr_get', typed['xhr_get']],
        ['navigation_http1', overHttp1],
        ['navigation_link', viaLink],
        ['fetch_post_empty', typed['fetch_post_empty']],
        ['xhr_post_empty', typed['xhr_post_empty']],
        ['fetch_post_empty_http1', typedHttp1['fetch_post_empty']],
        ['xhr_post_empty_http1', typedHttp1['xhr_post_empty']],
        ...forms,
      ] as const) {
        if (observation == null) {
          throw new Error(`the capture has no ${name}: the page could not ask the echo`);
        }
        requests[name] = request(observation);
      }
      return {
        engine: subject.engine,
        browser_version: context.browserVersion,
        os: subject.claimedOs,
        recorded: options.recorded ?? new Date().toISOString().slice(0, 10),
        ja4: navigation.tls.ja4,
        ja4_r: navigation.tls.ja4_r,
        tls: capturedTls(navigation.tls),
        akamai: navigation.http2.akamai,
        ...(navigation.http2.headers_priority === null
          ? {}
          : { headers_priority: navigation.http2.headers_priority }),
        headers: navigation.http2.headers.map(([name]) => name),
        requests,
      };
    } finally {
      await context.close();
    }
  } finally {
    await engine.close();
    await proxy.stop();
  }
}

/** The fixture file content: pretty JSON with a final newline. */
export function serializeCapture(capture: EchoCapture): string {
  return `${JSON.stringify(capture, null, 2)}\n`;
}

/** The fixture file name of a capture: `chromium-155.json`. */
export function captureFileName(capture: EchoCapture): string {
  return `${capture.engine}-${capture.browser_version.split('.')[0] ?? 'unknown'}.json`;
}

/**
 * The command line of a capture, shared by both engines' entry points:
 *
 *   node dist/testing/capture-echo-bin.js --host echo.kage.test --port 8443 \
 *     --ca ca.pem --out-dir tests/fixtures/fingerprints/browser
 *
 * `scripts/capture-browser-fingerprint.sh` starts the echo and calls it.
 */
export async function captureMain(subject: CaptureSubject, args: readonly string[]): Promise<void> {
  const option = (name: string): string => {
    const index = args.indexOf(`--${name}`);
    const value = index >= 0 ? args[index + 1] : undefined;
    if (value === undefined) {
      throw new Error(`missing --${name}`);
    }
    return value;
  };
  try {
    const capture = await captureEcho(subject, {
      echoHost: option('host'),
      echoPort: Number(option('port')),
      caFile: option('ca'),
    });
    const file = path.join(option('out-dir'), captureFileName(capture));
    writeFileSync(file, serializeCapture(capture));
    process.stdout.write(
      `${file}\n  ${capture.engine} ${capture.browser_version} claiming ${capture.os}\n  ja4    ${capture.ja4}\n  akamai ${capture.akamai}\n  header order of a typed navigation:\n    ${capture.headers.join(', ')}\n`,
    );
  } catch (error) {
    process.stderr.write(
      `capture failed: ${error instanceof Error ? error.message : String(error)}\n`,
    );
    process.exitCode = 1;
  }
}
