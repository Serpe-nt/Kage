/**
 * What a browser may take in memory while its driver unpacks a body.
 *
 * The size of a body is known by what the browser lists of a page's answers,
 * and a page has a say in that list. Whatever it makes the list say, the
 * browser's own process shows what is really unpacked.
 */
import { readFileSync } from 'node:fs';

import type { BrowserProcess, EngineLog } from '@kage/engine-core';

/** What the browser may take, in bytes. */
export interface GuardLimits {
  /** Whatever is asked for: a page takes memory for much else at the same time. */
  readonly base: number;
  /** For each byte asked for. The driver takes some thirty-five. */
  readonly each: number;
  /** The most bytes that count, however many were asked for one after another. */
  readonly most: number;
}

/**
 * An honest page may take much while a body is read. Measured with answers read
 * all through its load: 670 MB while one of 7 MB was, on a page with twelve
 * large WebGL scenes, where 1280 are allowed; the whole load, most of which no
 * body falls into, took 2.3 GB. A picture of a page of noise 32,000 pixels high
 * took 1.1 GB, so the two are kept apart
 * (`BoundedBodies.apart`). The bodies of one browser under way at once are one
 * of 16 MB at most and small ones: what it took for those before them it uses
 * again.
 */
export const GUARD_LIMITS: GuardLimits = { base: 1_000_000_000, each: 40, most: 24_000_000 };

/** How often the memory is read. The driver takes some 15 MB in that time. */
const LOOK_MS = 50;

/** The bytes a page of memory has on the platforms the browser is built for. */
const PAGE = 4096;

/** The memory a process has, in bytes; `null` where the host does not tell. */
export function memoryOf(pid: number): number | null {
  try {
    return Number(readFileSync(`/proc/${String(pid)}/statm`, 'latin1').split(' ')[1]) * PAGE;
  } catch {
    return null;
  }
}

/** How long the sizes told on a site's pages are not believed once one cost a browser. */
const DOUBTED_MS = 24 * 60 * 60 * 1000;

/** The most sites remembered; beyond them the first is forgotten. */
const DOUBTED_KEPT = 4096;

/**
 * The sites on whose pages a body took far more memory than its size, for
 * every browser of the sidecar. The request that met it fails and is made
 * again by another persona: that one is not to lose its browser too.
 */
export class DoubtedSites {
  private readonly until = new Map<string, number>();

  add(hosts: Iterable<string>): void {
    for (const host of hosts) {
      this.until.delete(host);
      this.until.set(host, Date.now() + DOUBTED_MS);
      const [first] = this.until.keys();
      if (this.until.size > DOUBTED_KEPT && first !== undefined) {
        this.until.delete(first);
      }
    }
  }

  hasOneOf(hosts: Iterable<string>): boolean {
    return [...hosts].some((host) => (this.until.get(host) ?? 0) > Date.now());
  }
}

/** What the guard of one browser needs. */
export interface BodyGuardParts {
  readonly process: BrowserProcess;
  readonly personaId: string;
  readonly log: EngineLog;
  readonly limits?: GuardLimits;
  readonly memory?: (pid: number) => number | null;
}

/** A body the driver is unpacking. */
interface Running {
  readonly weight: number;
  /** The bytes asked for since it was, with those under way then. */
  asked: number;
  /** What the browser had as it was asked for. */
  readonly before: number | null;
  readonly ends: () => void;
}

/**
 * Ends a browser that takes far more memory for the bodies its driver is
 * asked for than they can need, as one is that writes too long a message:
 * the running request fails, and the next one starts it again on the same
 * profile. No other browser is touched, and none that comes to that site
 * later is ended for it ({@link DoubtedSites}).
 */
export class BodyGuard {
  /** Each is counted from its own beginning, however long others go on. */
  private readonly running = new Set<Running>();
  private timer: NodeJS.Timeout | undefined;
  private ended: Promise<unknown> = Promise.resolve();

  constructor(private readonly parts: BodyGuardParts) {}

  /**
   * Watches the browser while `work` has its driver unpack `weight` bytes.
   *
   * @param ends called as the browser is ended.
   */
  async during<T>(
    weight: number,
    work: () => Promise<T>,
    ends: () => void = () => undefined,
  ): Promise<T> {
    let asked = weight;
    for (const other of this.running) {
      other.asked += weight;
      asked += other.weight;
    }
    const one: Running = { weight, asked, before: this.memory(), ends };
    if (this.running.size === 0) {
      this.timer = setInterval(() => {
        this.look();
      }, LOOK_MS);
      this.timer.unref();
    }
    this.running.add(one);
    try {
      return await work();
    } finally {
      this.running.delete(one);
      if (this.running.size === 0) {
        clearInterval(this.timer);
      }
    }
  }

  /** Waits for the process of a browser that was ended here; for any other, not at all. */
  gone(): Promise<unknown> {
    return this.ended;
  }

  private memory(): number | null {
    return (this.parts.memory ?? memoryOf)(this.parts.process.pid);
  }

  private look(): void {
    const { base, each, most } = this.parts.limits ?? GUARD_LIMITS;
    const now = this.memory();
    for (const { asked, before } of this.running) {
      if (now === null || before === null || now - before <= base + each * Math.min(asked, most)) {
        continue;
      }
      clearInterval(this.timer);
      this.parts.log.warn(
        { persona_id: this.parts.personaId, bytes: now - before, asked_bytes: asked },
        'a body takes far more memory than its size: the browser is ended',
      );
      for (const { ends } of this.running) {
        ends();
      }
      this.ended = this.parts.process.kill().catch(() => undefined);
      return;
    }
  }
}
