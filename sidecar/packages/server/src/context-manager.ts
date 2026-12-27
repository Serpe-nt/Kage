import { createHash, randomUUID } from 'node:crypto';

import type { OpenContextRequest } from '@kage/contract';
import { EngineError, type Engine, type EngineContext, type EngineLog } from '@kage/engine-core';

/** Why a context was closed; a metric label. */
export type CloseReason = 'requested' | 'idle' | 'failed' | 'shutdown';

/** What the manager reports about itself; the server turns these into metrics. */
export interface ContextEvents {
  opened(result: 'opened' | 'reused' | 'refused' | 'failed'): void;
  closed(reason: CloseReason): void;
  recycled(): void;
}

/** Limits of the manager (spec §10.1, §10.6). */
export interface ContextLimits {
  /** Most contexts open at once. */
  readonly maxContexts: number;
  /** A context unused for this long is closed. */
  readonly idleMs: number;
  /** A context's browser is restarted after this many navigations. */
  readonly maxPagesPerBrowser: number;
  /**
   * How long an operation that outlasted its bound may go on after its
   * context was closed before the engine counts as one that does not
   * answer (F103); 60 s unless said.
   */
  readonly abandonedGraceMs?: number;
  /**
   * How long a browser may take to close, 15 s unless said: what a request
   * of Kage's waits for at most (a replacement, the next open of the
   * persona's context, a close that was asked for, the close after a failed
   * operation). Past it the engine starts to count as one that does not
   * answer. The idle sweep and the shutdown hold up no request and wait
   * until the browser ended.
   */
  readonly closeBoundMs?: number;
}

/** {@link ContextLimits.closeBoundMs} where nothing is said. */
const DEFAULT_CLOSE_BOUND_MS = 15_000;

/** An operation, or a browser's close, that outlasted its bound and has not ended since. */
interface Abandoned {
  readonly what: 'an operation on' | 'the browser of';
  readonly since: number;
  readonly contextId: string;
}

/** A browser that is closing: its persona's profile is its own until it ended. */
interface Closing {
  readonly context: EngineContext;
  /** Settles once it closed. */
  readonly ended: Promise<void>;
  /** Whether it closed within the bound; settles at the bound at the latest. */
  readonly inTime: Promise<boolean>;
}

/**
 * What an operation does to its context: `loads` pages, which counts toward
 * the recycle limit, `sets` state that the next page is to find, or only
 * `reads` what is there.
 */
export type Use = 'loads' | 'sets' | 'reads';

/** One open context as the manager keeps it. */
export interface ManagedContext {
  readonly id: string;
  readonly personaId: string;
  /** When its browser was opened: the one it has now. */
  openedAt: Date;
  /** The engine's context; another one once its browser was replaced. */
  context: EngineContext;
}

/** What a flow asked to act with, and what became of it (F388). */
export interface Permit {
  readonly id: string;
  /** Whether the flow was let act; `null` while it waits. Said once: neither answer changes. */
  acts: boolean | null;
  /** Lets it go on. */
  readonly go: () => void;
}

interface Entry extends ManagedContext {
  /** The request it was opened with: needed to restart its browser. Holds the proxy password; never logged. */
  readonly request: OpenContextRequest;
  readonly requestHash: string;
  lastUsed: number;
  busy: boolean;
  /** Whether it was opened again while the operation that runs now ran. */
  wanted: boolean;
  /** Settles once the replacement of its browser that runs now ended; `null` while none does. */
  replacing: Promise<void> | null;
  navigations: number;
  /** The addresses its proxy's host had as its browser was started, and the last ones known; empty while none ever were (F560). */
  proxyAtStart: readonly string[];
  proxyNow: readonly string[];
  /** The last one a flow of the context asked with; kept once the flow is over, for a caller whose answer was lost. */
  permit: Permit | null;
}

/** How an open that threw is counted: a persona whose browser still closes may be asked for again, and nothing failed (F266, F556). */
const notOpened = (error: unknown): 'refused' | 'failed' =>
  error instanceof EngineError && error.code === 'context_busy' ? 'refused' : 'failed';

/** A canonical form of a value: object keys sorted, so equal requests hash equally. */
function canonical(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(canonical);
  }
  if (typeof value === 'object' && value !== null) {
    return Object.fromEntries(
      Object.entries(value)
        .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
        .map(([key, inner]) => [key, canonical(inner)]),
    );
  }
  return value;
}

const hashRequest = (request: OpenContextRequest): string =>
  createHash('sha256')
    .update(JSON.stringify(canonical(request)))
    .digest('hex');

/**
 * Keeps the persona contexts of one sidecar container (spec §10.1, §10.6).
 *
 * - At most `maxContexts` are open or opening.
 * - A persona has at most one context. Opening it again with the same
 *   parameters returns the open one; with other parameters it is a conflict.
 * - One operation runs on a context at a time; a second one is refused as
 *   busy and not queued, because Kage paces a persona itself.
 * - A context that was not used for `idleMs` is closed; its profile stays
 *   on disk and Kage opens it again on demand.
 * - After `maxPagesPerBrowser` navigations a context's browser is replaced
 *   when the context is opened next, before anything is handed to it, with
 *   the same profile and under the same id; the context counts as opened
 *   then, not as reused. So is one its engine says must be replaced
 *   ({@link EngineContext.worn}), and one whose proxy's host has none of the
 *   addresses left that it had as the browser was started: the browser goes
 *   on asking at the old one for a while (F560). A context that was busy as
 *   it was opened gets its new browser as soon as that operation ends, and
 *   stays busy until then. One that is used on without being opened again gets it
 *   before the next operation that loads pages or sets state, which is
 *   refused as busy.
 * - No browser is started on a profile while the one before it has not
 *   ended. A close that outlasts `closeBoundMs` is left behind: the
 *   persona's context is not opened again until it ended.
 */
export class ContextManager {
  private readonly entries = new Map<string, Entry>();
  private readonly byPersona = new Map<string, string>();
  private readonly opening = new Map<string, Promise<Entry>>();
  private readonly abandoned = new Set<Abandoned>();
  /** The browsers that are closing, by persona. */
  private readonly closing = new Map<string, Closing>();
  private timer: NodeJS.Timeout | null = null;

  constructor(
    private readonly engine: Engine,
    private readonly limits: ContextLimits,
    private readonly events: ContextEvents,
    private readonly log: EngineLog,
    private readonly now: () => number = Date.now,
    /** The addresses a proxy's host has now, none where nobody knows; without it none is looked up. */
    private readonly proxyAddresses?: (server: string) => Promise<readonly string[]>,
  ) {}

  /** Contexts open or being opened. */
  get count(): number {
    return this.entries.size + this.opening.size;
  }

  /** Starts closing idle contexts on a timer. The timer never keeps the process alive. */
  start(): void {
    if (this.timer === null) {
      const interval = Math.max(250, Math.min(15_000, Math.floor(this.limits.idleMs / 4)));
      this.timer = setInterval(() => {
        void this.sweep();
      }, interval);
      this.timer.unref();
    }
  }

  /**
   * Opens the persona's context, or returns the one that is open.
   *
   * @throws {EngineError} `context_limit`, `context_conflict`, `context_busy` while the browser the persona had before still closes, or what the engine throws.
   */
  async open(request: OpenContextRequest): Promise<{ managed: ManagedContext; reused: boolean }> {
    const requestHash = hashRequest(request);
    const proxyNow =
      this.proxyAddresses === undefined ? [] : await this.proxyAddresses(request.proxy.server);
    // An open for the same persona whose browser another call is starting
    // waits for that one instead of starting another, and looks again: of
    // several that waited for one that failed, the first starts the next.
    for (
      let starting = this.starting(request.persona_id);
      starting !== null;
      starting = this.starting(request.persona_id)
    ) {
      await starting.catch(() => undefined);
    }
    // Nothing is awaited from here until the open or the replacement is noted.
    const existing = this.entryOf(request.persona_id);
    if (existing !== undefined) {
      if (existing.requestHash !== requestHash) {
        this.events.opened('refused');
        throw new EngineError(
          'context_conflict',
          `persona ${request.persona_id} has an open context with other parameters: close it first`,
        );
      }
      existing.lastUsed = this.now();
      if (proxyNow.length > 0) {
        existing.proxyNow = proxyNow;
        // The first ones known are what later ones are compared with.
        if (existing.proxyAtStart.length === 0) {
          existing.proxyAtStart = proxyNow;
        }
      }
      // A busy browser is its operation's: it is replaced once that ended.
      existing.wanted = existing.busy;
      const due = existing.busy ? null : this.due(existing);
      if (due !== null) {
        try {
          await this.replace(existing, due);
        } catch (error) {
          this.events.opened(notOpened(error));
          throw error;
        }
        // The session it had ended with its browser: what is there is what
        // the profile keeps.
        this.events.opened('opened');
        return { managed: existing, reused: false };
      }
      this.events.opened('reused');
      return { managed: existing, reused: true };
    }
    if (this.count >= this.limits.maxContexts) {
      this.events.opened('refused');
      throw new EngineError(
        'context_limit',
        `this container already runs ${this.limits.maxContexts} contexts`,
      );
    }
    // The browser the persona had before may still write the profile.
    const before = this.closing.get(request.persona_id);
    const opened =
      before === undefined
        ? this.engine.openContext(request)
        : this.endsInTime(before).then((ended) => {
            if (!ended) {
              // Nothing was opened and nothing failed: the persona is busy
              // with the browser it had, and may be asked for again (F266).
              throw new EngineError(
                'context_busy',
                `the browser persona ${request.persona_id} had before has not closed yet`,
              );
            }
            return this.engine.openContext(request);
          });
    const started = opened.then((context): Entry => {
      const entry: Entry = {
        id: randomUUID(),
        personaId: request.persona_id,
        openedAt: new Date(this.now()),
        context,
        request,
        requestHash,
        lastUsed: this.now(),
        busy: false,
        wanted: false,
        replacing: null,
        navigations: 0,
        proxyAtStart: proxyNow,
        proxyNow,
        permit: null,
      };
      this.entries.set(entry.id, entry);
      this.byPersona.set(entry.personaId, entry.id);
      return entry;
    });
    this.opening.set(request.persona_id, started);
    try {
      const entry = await started;
      this.events.opened('opened');
      return { managed: entry, reused: false };
    } catch (error) {
      this.events.opened(notOpened(error));
      throw error;
    } finally {
      this.opening.delete(request.persona_id);
    }
  }

  private entryOf(personaId: string): Entry | undefined {
    const id = this.byPersona.get(personaId);
    return id === undefined ? undefined : this.entries.get(id);
  }

  /** The start of a browser for the persona that runs now, its first or one in place of another. */
  private starting(personaId: string): Promise<unknown> | null {
    return this.opening.get(personaId) ?? this.entryOf(personaId)?.replacing ?? null;
  }

  /** Why the browser of a context is to be replaced before it loads another page; `null` while it is not. */
  private due(entry: Entry): string | null {
    const worn = entry.context.worn ?? null;
    if (worn !== null) {
      return worn;
    }
    const { proxyAtStart, proxyNow } = entry;
    if (proxyAtStart.length > 0 && !proxyNow.some((address) => proxyAtStart.includes(address))) {
      return 'its proxy has another address';
    }
    return entry.navigations >= this.limits.maxPagesPerBrowser
      ? `it ran ${entry.navigations} navigations`
      : null;
  }

  /**
   * Puts another browser in place of the one a context has, on the same
   * profile and under the same id. The context is busy meanwhile; one whose
   * browser could not be replaced is closed.
   *
   * @throws {EngineError} `context_busy` when the old browser did not close in time, or what the engine throws.
   */
  private replace(entry: Entry, reason: string): Promise<void> {
    const { id, personaId } = entry;
    entry.busy = true;
    const work = async (): Promise<void> => {
      try {
        this.log[entry.context.worn == null ? 'info' : 'warn'](
          { context_id: id, persona: personaId, reason },
          'the browser is replaced before its next operation',
        );
        if (!(await this.shut(entry).inTime)) {
          throw new EngineError(
            'context_busy',
            'the browser to be replaced did not close in time; its context was closed',
          );
        }
        entry.context = await this.engine.openContext(entry.request);
        entry.openedAt = new Date(this.now());
        entry.navigations = 0;
        entry.proxyAtStart = entry.proxyNow;
        this.events.recycled();
        this.log.info({ context_id: id, persona: personaId }, 'browser recycled');
      } catch (error) {
        this.log.error(
          { err: error, context_id: id, persona: personaId },
          'replacing a browser failed; its context is closed',
        );
        this.forget(entry, 'failed');
        throw error;
      } finally {
        entry.replacing = null;
        entry.busy = false;
        entry.lastUsed = this.now();
      }
    };
    entry.replacing = work();
    return entry.replacing;
  }

  /**
   * Remembers what a flow of a context asks to act with, in place of the one before.
   *
   * @throws {EngineError} `context_not_found`.
   */
  asksWith(id: string, permit: Permit): void {
    this.entry(id).permit = permit;
  }

  /**
   * Lets the flow that asked with a permit act, also while it runs, unless it
   * has given up.
   *
   * @returns whether it was let act, now or before: the same each time.
   * @throws {EngineError} `context_not_found`, or `permit_unknown` when it is not the last one of the context.
   */
  letAct(id: string, permitId: string): boolean {
    const { permit } = this.entry(id);
    if (permit?.id !== permitId) {
      throw new EngineError(
        'permit_unknown',
        `the last flow of context ${id} that asked to act did not ask with this permit`,
      );
    }
    if (permit.acts === null) {
      permit.acts = true;
      permit.go();
    }
    return permit.acts;
  }

  private entry(id: string): Entry {
    const entry = this.entries.get(id);
    if (entry === undefined) {
      throw new EngineError(
        'context_not_found',
        `no open context has the id ${id}: it was closed, or closed itself after being idle`,
      );
    }
    return entry;
  }

  /**
   * Runs one operation on a context.
   *
   * A failure that is not an answer of the contract means the browser is in
   * an unknown state: the context is closed, and Kage opens it again.
   *
   * With a `boundMs` the operation is waited for that long at most (F103):
   * one that has not ended by then is left behind, its context is closed
   * (which ends the browser it hangs on), and the request is answered
   * `internal`. Kage opens the context again for its next request.
   *
   * A browser that is to be replaced is replaced as its context is opened,
   * or, where this operation runs then, as soon as it ended: whoever opened
   * it finds it busy until then, and puts nothing into the browser that is
   * thrown away. One that is to be replaced all the same when an operation
   * comes was not opened since it wore out, which Kage always does: the
   * replacement starts and the operation is refused as busy, so that none of
   * it is counted as the page's time. What only reads is let through.
   *
   * @param use what the operation does to the context.
   * @param boundMs longest the operation is waited for; none when absent.
   * @throws {EngineError} `context_not_found`, `context_busy`, `internal` past the bound, or what the operation throws.
   */
  async run<T>(
    id: string,
    use: Use,
    operation: (context: EngineContext) => Promise<T>,
    boundMs?: number,
  ): Promise<T> {
    const entry = this.entry(id);
    if (entry.busy) {
      throw new EngineError('context_busy', `context ${id} is running another operation`);
    }
    const due = use === 'reads' ? null : this.due(entry);
    if (due !== null) {
      // Its failure is logged, and the context is gone then.
      this.replace(entry, due).catch(() => undefined);
      throw new EngineError('context_busy', `the browser of context ${id} is being replaced`);
    }
    entry.busy = true;
    entry.lastUsed = this.now();
    try {
      if (use === 'loads') {
        entry.navigations += 1;
      }
      const work = operation(entry.context);
      return boundMs === undefined ? await work : await this.within(entry, work, boundMs);
    } catch (error) {
      if (!(error instanceof EngineError)) {
        this.log.error(
          { err: error, context_id: id, persona: entry.personaId },
          'operation failed; closing the context',
        );
        await this.remove(entry, 'failed')?.inTime;
      }
      throw error;
    } finally {
      entry.busy = false;
      entry.lastUsed = this.now();
      const worn = entry.wanted && this.entries.has(id) ? this.due(entry) : null;
      entry.wanted = false;
      if (worn !== null) {
        this.replace(entry, worn).catch(() => undefined);
      }
    }
  }

  /**
   * Waits for an operation for `boundMs` at most. Past it the operation is
   * left behind and its context closed; until it ends it counts toward
   * {@link ContextManager.stalled}.
   */
  private within<T>(entry: Entry, work: Promise<T>, boundMs: number): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        const left: Abandoned = {
          what: 'an operation on',
          since: this.now(),
          contextId: entry.id,
        };
        this.abandoned.add(left);
        const settled = () => {
          this.abandoned.delete(left);
        };
        work.then(settled, settled);
        this.log.error(
          { context_id: entry.id, persona: entry.personaId, bound_ms: boundMs },
          'an operation outlasted its bound; closing its context',
        );
        this.remove(entry, 'failed');
        reject(
          new EngineError(
            'internal',
            `the operation did not end within its bound of ${boundMs} ms; its context was closed`,
          ),
        );
      }, boundMs);
      work.then(
        (value) => {
          clearTimeout(timer);
          resolve(value);
        },
        (error: unknown) => {
          clearTimeout(timer);
          reject(error instanceof Error ? error : new Error(String(error)));
        },
      );
    });
  }

  /**
   * Why the engine counts as one that does not answer: an operation that
   * outlasted its bound, or a browser's close that did, has not ended for
   * the grace after it (F103). `null` while every operation ends.
   */
  stalled(): string | null {
    const grace = this.limits.abandonedGraceMs ?? 60_000;
    const now = this.now();
    for (const left of this.abandoned) {
      if (now - left.since >= grace) {
        return `${left.what} context ${left.contextId} has not ended ${Math.round((now - left.since) / 1000)} s after its bound, though its context was closed`;
      }
    }
    return null;
  }

  /** Takes a context off the table; `false` when it was off already. */
  private forget(entry: Entry, reason: CloseReason): boolean {
    if (!this.entries.delete(entry.id)) {
      return false;
    }
    this.byPersona.delete(entry.personaId);
    this.events.closed(reason);
    return true;
  }

  /** Takes a context off the table and closes its browser; `null` when it was off already. */
  private remove(entry: Entry, reason: CloseReason): Closing | null {
    return this.forget(entry, reason) ? this.shut(entry) : null;
  }

  /**
   * Closes the browser of a context. One that has not ended within
   * `closeBoundMs` counts toward {@link ContextManager.stalled}, and its
   * persona's context is not opened again, until it ended.
   */
  private shut(entry: Entry): Closing {
    const { context, id, personaId } = entry;
    const before = this.closing.get(personaId);
    if (before?.context === context) {
      return before;
    }
    const boundMs = this.limits.closeBoundMs ?? DEFAULT_CLOSE_BOUND_MS;
    const ended = context.close().catch((error: unknown) => {
      this.log.warn({ err: error, context_id: id }, 'closing a context failed');
    });
    const inTime = new Promise<boolean>((resolve) => {
      let left: Abandoned | null = null;
      const timer = setTimeout(() => {
        left = { what: 'the browser of', since: this.now(), contextId: id };
        this.abandoned.add(left);
        this.log.error(
          { context_id: id, persona: personaId, bound_ms: boundMs },
          'a browser did not close within its bound',
        );
        resolve(false);
      }, boundMs);
      void ended.then(() => {
        clearTimeout(timer);
        if (left !== null) {
          this.abandoned.delete(left);
        }
        if (this.closing.get(personaId)?.context === context) {
          this.closing.delete(personaId);
        }
        resolve(true);
      });
    });
    const closing: Closing = { context, ended, inTime };
    this.closing.set(personaId, closing);
    return closing;
  }

  /**
   * Whether a browser that is closing ends within `closeBoundMs` from now:
   * every open waits for it anew, however long ago it began to close, so
   * that a caller that asks again is not refused at once each time (F266).
   */
  private async endsInTime({ ended }: Closing): Promise<boolean> {
    let timer: NodeJS.Timeout | undefined;
    const late = new Promise<boolean>((resolve) => {
      timer = setTimeout(() => {
        resolve(false);
      }, this.limits.closeBoundMs ?? DEFAULT_CLOSE_BOUND_MS);
    });
    return Promise.race([ended.then(() => true), late]).finally(() => {
      clearTimeout(timer);
    });
  }

  /**
   * Closes a context and flushes its profile.
   *
   * @param end whether an operation that runs on it ends with its browser, as at a shutdown.
   * @throws {EngineError} `context_not_found`, `context_busy` while an operation runs on it and `end` is not set, or `internal` when its browser did not end within `closeBoundMs`: the context is gone, its profile may not be flushed.
   */
  async close(id: string, end = false): Promise<void> {
    const entry = this.entry(id);
    if (entry.busy && !end) {
      throw new EngineError('context_busy', `context ${id} is running an operation`);
    }
    // The browser that takes the place of a worn one is closed once it is there.
    if (entry.replacing) {
      await entry.replacing.catch(() => undefined);
    }
    if ((await this.remove(entry, 'requested')?.inTime) === false) {
      throw new EngineError(
        'internal',
        `the browser of context ${id} did not close in time; its context was closed`,
      );
    }
  }

  /** Closes every context that was idle for too long. Returns how many. */
  async sweep(): Promise<number> {
    const cutoff = this.now() - this.limits.idleMs;
    const idle = [...this.entries.values()].filter(
      (entry) => !entry.busy && entry.lastUsed <= cutoff,
    );
    await Promise.all(
      idle.map(async (entry) => {
        this.log.info(
          { context_id: entry.id, persona: entry.personaId },
          'closing an idle context',
        );
        await this.remove(entry, 'idle')?.ended;
      }),
    );
    return idle.length;
  }

  /**
   * Stops the timer and closes everything, for a shutdown: a context an
   * operation runs on too, which ends with its browser. One whose browser
   * starts just then is closed once it is there; the others do not wait for it.
   */
  async closeAll(): Promise<void> {
    if (this.timer !== null) {
      clearInterval(this.timer);
      this.timer = null;
    }
    const end = async (entry: Entry): Promise<void> => {
      await entry.replacing?.catch(() => undefined);
      await this.remove(entry, 'shutdown')?.ended;
    };
    await Promise.all([
      ...[...this.entries.values()].map(end),
      ...[...this.opening.values()].map(async (opening) => {
        const entry = await opening.catch(() => null);
        if (entry !== null) {
          await end(entry);
        }
      }),
    ]);
  }
}
