import type {
  AppliedIdentity,
  EngineName,
  ErrorCode,
  ExportStateRequest,
  ExportStateResponse,
  FlowEvent,
  FlowRequest,
  GeneratePersonaRequest,
  GeneratePersonaResponse,
  UpgradePersonaRequest,
  UpgradePersonaResponse,
  ImportStateRequest,
  ImportStateResponse,
  NavigateRequest,
  OpenContextRequest,
  PageResult,
  PersonaGenerator,
  SelftestPage,
  SelftestRequest,
  SelftestResponse,
} from '@kage/contract';

import type { ArtifactWriter } from './artifacts.js';
import type { MessageLimits } from './driver-pipe.js';
import type { AskToAct } from './flow/executor.js';

/** Facts an engine reports through `GET /v1/health`. */
export interface EngineStatus {
  /** Full version of the browser the engine drives; `null` for a stub. */
  readonly browserVersion: string | null;
}

/**
 * A failure the server turns into an error answer of the contract. Anything
 * else an engine throws becomes `internal`.
 */
export class EngineError extends Error {
  override readonly name = 'EngineError';

  constructor(
    readonly code: ErrorCode,
    message: string,
    options?: ErrorOptions,
  ) {
    super(message, options);
  }
}

/**
 * The browser could not print the page for now, or not any more until it
 * is replaced: no other part of a capture is the worse for it (the review
 * of #116).
 */
export class PrintUnavailable extends EngineError {
  /**
   * @param sent whether the print was asked of the browser all the same: the page may have seen its events (the third review of #116).
   * @param began whether the page's own print is known to have begun and what the page does itself is taken to be why there is no file of it, in another browser too: what it loads for its print did not come for so long (F345), or it wrote itself anew meanwhile or before (F405).
   */
  constructor(
    message: string,
    readonly sent = false,
    readonly began = false,
  ) {
    super('internal', message);
  }
}

/** The browser cannot draw the page as a picture: no other part of a capture is the worse for it (F333). */
export class ScreenshotUnavailable extends EngineError {
  constructor(message: string, options?: ErrorOptions) {
    super('internal', message, options);
  }
}

/** What an operation on a context may use besides its request. */
export interface OperationEnv {
  /** Writes files below the artifacts volume. */
  readonly artifacts: ArtifactWriter;
  /** Directory below the artifacts volume when the request names none. */
  readonly defaultArtifactPrefix: string;
  /**
   * Aborted when the caller of the operation went away (it hung up): a
   * flow stops before its next step, and the step under way is finished
   * (F175); what any operation leaves loading is stopped at once as it
   * ends (F277). Absent: nobody stops the operation.
   */
  readonly signal?: AbortSignal;
  /** What a flow asks before it acts for the first time (F388). Absent: it need not ask. */
  readonly askToAct?: AskToAct;
}

/** One open persona context: a browser, its profile, its display, its proxy. */
export interface EngineContext {
  /** Full version of the browser that runs the context. */
  readonly browserVersion: string;
  /** What the engine really applied. */
  readonly applied: AppliedIdentity;
  /**
   * Why the context's browser must be replaced before the next operation
   * that loads pages, with the same profile; `null` while it need not be,
   * which may change while an operation runs. An engine
   * whose browser never wears out leaves it out.
   */
  readonly worn?: string | null;
  navigate(request: NavigateRequest, env: OperationEnv): Promise<PageResult>;
  /**
   * Runs a flow. Every finished step and the final result are handed to
   * `emit` as they happen; the promise resolves after the final event.
   */
  flow(request: FlowRequest, env: OperationEnv, emit: (event: FlowEvent) => void): Promise<void>;
  exportState(request: ExportStateRequest): Promise<ExportStateResponse>;
  importState(request: ImportStateRequest): Promise<ImportStateResponse>;
  selftest(request: SelftestRequest, env: OperationEnv): Promise<SelftestResponse>;
  /** Closes the browser and flushes the profile. Safe to call more than once. */
  close(): Promise<void>;
}

/** What a generator draws a device for: the request, whose choice of a generator is made by then. */
export type DeviceRequest = Omit<GeneratePersonaRequest, 'generator'>;

/**
 * What every engine package implements. The server only talks to this
 * interface, so both engines stay interchangeable behind one contract.
 */
export interface Engine {
  readonly name: EngineName;
  status(): EngineStatus;
  generatePersona(request: GeneratePersonaRequest): Promise<GeneratePersonaResponse>;
  /**
   * Moves a stored fingerprint to the browser major the engine runs, as a
   * browser's own update moves it: deterministic, and a
   * document of that major comes back unchanged.
   */
  upgradePersona(request: UpgradePersonaRequest): Promise<UpgradePersonaResponse>;
  /** Opens a context. The server enforces the cap, the idle close and the one-context-per-persona rule. */
  openContext(request: OpenContextRequest): Promise<EngineContext>;
  /** Releases every browser resource. Safe to call more than once. */
  close(): Promise<void>;
}

/** What an engine is created with: the server's configuration, as far as engines need it. */
export interface EngineOptions {
  /** Root of the personas volume; profile directories live below it. */
  readonly personasDir: string;
  /** Whether a persona may claim another operating system than the host's. */
  readonly allowCrossOsClaims: boolean;
  /** Where WebGL comes from. */
  readonly gl: 'none' | 'swiftshader' | 'llvmpipe' | 'host';
  /** Default page set of a self-test: Kage's own pages only. */
  readonly selftestPages: readonly SelftestPage[];
  /**
   * The sound server the browsers use, as `PULSE_SERVER` takes it. Absent:
   * a browser finds whatever the machine has, in a container nothing.
   */
  readonly audioServer?: string;
  /** How many bytes one message of a browser has at most; `MESSAGE_LIMITS` where absent. */
  readonly messageLimits?: MessageLimits;
  /**
   * The generator the operator set for new Firefox personas. The engine
   * makes sure it can run before it reports ready; a request names the one
   * it wants (`generator`) whatever this says. Absent: `camoufox-js`.
   */
  readonly personaGenerator?: PersonaGenerator;
  /** Receives log lines; the server passes its pino logger. */
  readonly log: EngineLog;
}

/** The part of a pino logger engines use. */
export interface EngineLog {
  info(fields: Record<string, unknown>, message: string): void;
  warn(fields: Record<string, unknown>, message: string): void;
  error(fields: Record<string, unknown>, message: string): void;
}

/** A log that drops everything, for tests. */
export const silentLog: EngineLog = {
  info: () => undefined,
  warn: () => undefined,
  error: () => undefined,
};

/** Shape of an engine package: the server loads it through the `ENGINE` switch. */
export interface EngineModule {
  createEngine(options: EngineOptions): Engine | Promise<Engine>;
}

/**
 * An engine that launches no browser: health works, everything else answers
 * `not_implemented`. For tests of what stands around an engine.
 */
export function createStubEngine(name: EngineName): Engine {
  const refuse = (): Promise<never> =>
    Promise.reject(new EngineError('not_implemented', `the ${name} engine is not implemented yet`));
  return {
    name,
    status: () => ({ browserVersion: null }),
    generatePersona: refuse,
    upgradePersona: refuse,
    openContext: refuse,
    close: () => Promise.resolve(),
  };
}
