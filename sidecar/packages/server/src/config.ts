import { readFileSync } from 'node:fs';

import {
  EngineNameSchema,
  GlModeSchema,
  PersonaGeneratorSchema,
  type EngineName,
  type GlMode,
  type PersonaGenerator,
  type SelftestPage,
} from '@kage/contract';
import { z } from 'zod';

const LogLevelSchema = z.enum(['fatal', 'error', 'warn', 'info', 'debug', 'trace', 'silent']);
export type LogLevel = z.infer<typeof LogLevelSchema>;

/** Shortest shared secret the server accepts. `just setup` generates 64 hexadecimal characters. */
export const MIN_TOKEN_LENGTH = 24;

const flag = z
  .enum(['true', 'false'])
  .default('false')
  .transform((value) => value === 'true');

// An empty variable is how compose passes an optional value that is not set.
const url = z.preprocess(
  (value) => (value === '' ? undefined : value),
  z.url({ protocol: /^https?$/ }).optional(),
);

/**
 * Environment variables the server reads (spec §10.1, §10.6). `ENGINE` is
 * required and has no default: a container must say which engine it runs.
 * The shared secret is required too, as `SIDECAR_TOKEN` or as a file named
 * by `SIDECAR_TOKEN_FILE`.
 */
const EnvironmentSchema = z.object({
  ENGINE: EngineNameSchema,
  SIDECAR_HOST: z.string().min(1).default('0.0.0.0'),
  SIDECAR_PORT: z.coerce.number().int().min(1).max(65_535).default(8090),
  LOG_LEVEL: LogLevelSchema.default('info'),
  SIDECAR_TOKEN: z.string().optional(),
  SIDECAR_TOKEN_FILE: z.string().optional(),
  SIDECAR_MAX_CONTEXTS: z.coerce.number().int().min(1).max(32).default(3),
  SIDECAR_CONTEXT_IDLE_MS: z.coerce.number().int().min(1000).max(86_400_000).default(120_000),
  SIDECAR_MAX_PAGES_PER_BROWSER: z.coerce.number().int().min(1).max(1_000_000).default(500),
  // How long the server may stop answering before it ends itself, so that
  // the container's restart policy starts it again (F103); 0 never.
  SIDECAR_STALL_MS: z.coerce
    .number()
    .int()
    .refine((value) => value === 0 || (value >= 2000 && value <= 3_600_000), {
      message: '0, or 2000 to 3600000',
    })
    .default(30_000),
  SIDECAR_PERSONAS_DIR: z.string().min(1).default('/var/lib/kage/personas'),
  SIDECAR_ARTIFACTS_DIR: z.string().min(1).default('/var/lib/kage/artifacts'),
  SIDECAR_ALLOW_CROSS_OS_CLAIMS: flag,
  SIDECAR_FIREFOX_GENERATOR: PersonaGeneratorSchema.default('camoufox-js'),
  SIDECAR_GL: GlModeSchema.default('llvmpipe'),
  SIDECAR_AUDIO: z.enum(['none', 'pulse']).default('none'),
  SIDECAR_SELFTEST_PROBE_URL: url,
  SIDECAR_SELFTEST_ECHO_URL: url,
  SIDECAR_BODY_LIMIT_BYTES: z.coerce.number().int().min(1024).max(268_435_456).default(16_777_216),
  // Where traces go (spec §20): the collector's address with its path.
  SIDECAR_OTLP_ENDPOINT: z.preprocess(
    (value) => (value === '' ? undefined : value),
    z
      .url({ protocol: /^https?$/ })
      .refine((value) => new URL(value).pathname.endsWith('/v1/traces'), {
        message: 'the address is taken as written and must end in /v1/traces',
      })
      .refine(
        (value) => {
          const url = new URL(value);
          return url.username === '' && url.password === '' && url.search === '';
        },
        { message: 'the address holds no credentials and no query' },
      )
      .optional(),
  ),
  SIDECAR_SERVICE_NAME: z
    .string()
    .regex(/^[A-Za-z0-9._-]{1,64}$/)
    .optional(),
});

/** Validated server configuration. */
export interface ServerConfig {
  readonly engine: EngineName;
  readonly host: string;
  readonly port: number;
  readonly logLevel: LogLevel;
  /** The shared secret Kage sends as `X-Kage-Sidecar-Token`. */
  readonly token: string;
  /** Most persona contexts open at once (spec §10.1). */
  readonly maxContexts: number;
  /** A context that was not used for this long is closed (spec §10.6). */
  readonly contextIdleMs: number;
  /** A context's browser is restarted after this many navigations (spec §10.6). */
  readonly maxPagesPerBrowser: number;
  /**
   * How long the server may stop answering (its event loop, or an operation
   * that outlasted its bound and does not end) before it ends itself, so
   * that the container is restarted (F103); 0 never.
   */
  readonly stallMs: number;
  /** Where the personas volume is mounted. */
  readonly personasDir: string;
  /** Where the artifacts volume shared with Kage is mounted. */
  readonly artifactsDir: string;
  /**
   * Whether a persona may claim another operating system than the host's.
   * Off by default: on the pinned Chrome such a claim is contradicted by the
   * browser's own workers (ADR 0009).
   */
  readonly allowCrossOsClaims: boolean;
  /**
   * The generator the operator set for new Firefox personas
   * (`engines.firefox.generator` on Kage's side, ADR 0019): the Firefox
   * engine does not start when that one cannot run.
   */
  readonly personaGenerator: PersonaGenerator;
  /** Where WebGL comes from. */
  readonly gl: GlMode;
  /**
   * Whether the sidecar runs a sound server for its browsers: `pulse` on
   * the image, where there is no sound card; `none` where the machine has
   * its own or the tests do not need one.
   */
  readonly audio: 'none' | 'pulse';
  /** The self-test's default pages: Kage's own, never a third party's. */
  readonly selftestPages: readonly SelftestPage[];
  /** Largest request body. */
  readonly bodyLimitBytes: number;
  /** Where traces are sent; none when unset (spec §20). */
  readonly otlpEndpoint?: string;
  /** The `service.name` of the sidecar's spans: `kage-sidecar-<engine>` unless set. */
  readonly serviceName: string;
}

/** The environment does not describe a valid server configuration. */
export class ConfigError extends Error {
  override readonly name = 'ConfigError';
}

function readToken(
  env: { SIDECAR_TOKEN?: string | undefined; SIDECAR_TOKEN_FILE?: string | undefined },
  readFile: (path: string) => string,
): string {
  const direct = env.SIDECAR_TOKEN ?? '';
  const file = env.SIDECAR_TOKEN_FILE ?? '';
  if (direct !== '' && file !== '') {
    throw new ConfigError(
      'invalid sidecar configuration: set SIDECAR_TOKEN or SIDECAR_TOKEN_FILE, not both',
    );
  }
  let token = direct;
  if (file !== '') {
    try {
      token = readFile(file).trim();
    } catch (error) {
      throw new ConfigError(
        `invalid sidecar configuration: SIDECAR_TOKEN_FILE cannot be read: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  }
  if (token.length < MIN_TOKEN_LENGTH) {
    // Never echo the value: say only what is wrong with it.
    throw new ConfigError(
      token === ''
        ? 'invalid sidecar configuration: SIDECAR_TOKEN is required (or SIDECAR_TOKEN_FILE): the shared secret of Kage and its sidecars'
        : `invalid sidecar configuration: SIDECAR_TOKEN must have at least ${MIN_TOKEN_LENGTH} characters`,
    );
  }
  return token;
}

/**
 * Reads the server configuration from environment variables.
 *
 * @param readFile reads the token file; injectable for tests.
 * @throws {ConfigError} naming every variable that is missing or invalid, never a secret's value.
 */
export function loadConfig(
  env: NodeJS.ProcessEnv,
  readFile: (path: string) => string = (path) => readFileSync(path, 'utf8'),
): ServerConfig {
  const parsed = EnvironmentSchema.safeParse(env);
  if (!parsed.success) {
    const problems = parsed.error.issues
      .map((issue) => `${issue.path.join('.')}: ${issue.message}`)
      .join('; ');
    throw new ConfigError(`invalid sidecar configuration: ${problems}`);
  }
  const data = parsed.data;
  const selftestPages: SelftestPage[] = [];
  if (data.SIDECAR_SELFTEST_PROBE_URL !== undefined) {
    selftestPages.push({ id: 'probe', url: data.SIDECAR_SELFTEST_PROBE_URL, kind: 'probe' });
  }
  if (data.SIDECAR_SELFTEST_ECHO_URL !== undefined) {
    selftestPages.push({ id: 'echo', url: data.SIDECAR_SELFTEST_ECHO_URL, kind: 'echo' });
  }
  return {
    engine: data.ENGINE,
    host: data.SIDECAR_HOST,
    port: data.SIDECAR_PORT,
    logLevel: data.LOG_LEVEL,
    token: readToken(data, readFile),
    maxContexts: data.SIDECAR_MAX_CONTEXTS,
    contextIdleMs: data.SIDECAR_CONTEXT_IDLE_MS,
    maxPagesPerBrowser: data.SIDECAR_MAX_PAGES_PER_BROWSER,
    stallMs: data.SIDECAR_STALL_MS,
    personasDir: data.SIDECAR_PERSONAS_DIR,
    artifactsDir: data.SIDECAR_ARTIFACTS_DIR,
    allowCrossOsClaims: data.SIDECAR_ALLOW_CROSS_OS_CLAIMS,
    personaGenerator: data.SIDECAR_FIREFOX_GENERATOR,
    gl: data.SIDECAR_GL,
    audio: data.SIDECAR_AUDIO,
    selftestPages,
    bodyLimitBytes: data.SIDECAR_BODY_LIMIT_BYTES,
    ...(data.SIDECAR_OTLP_ENDPOINT === undefined
      ? {}
      : { otlpEndpoint: data.SIDECAR_OTLP_ENDPOINT }),
    serviceName: data.SIDECAR_SERVICE_NAME ?? `kage-sidecar-${data.ENGINE}`,
  };
}
