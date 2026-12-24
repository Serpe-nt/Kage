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
 * An honest page may take much while a body is read: measured, 840 to 940 MB
 * in all for six large WebGL scenes, 300 to 720 for a picture of a whole page
 * of noise. The bodies of one browser under way at once are one of 16 MB at
 * most and small ones: what it took for those before them it uses again.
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

/** What the guard of one browser needs. */
export interface BodyGuardParts {
  readonly process: BrowserProcess;
  readonly personaId: string;
  readonly log: EngineLog;
  readonly limits?: GuardLimits;
  readonly memory?: (pid: number) => number | null;
}

/**
 * Ends a browser that takes far more memory for the bodies its driver is
 * asked for than they can need, as one is that writes too long a message:
 * the running request fails, and the next one starts it again on the same
 * profile. No other browser is touched.
 */
export class BodyGuard {
  /** The bodies asked for now. */
  private running = 0;
  /** The bytes asked for since none was. */
  private asked = 0;
  private before: number | null = null;
  private timer: NodeJS.Timeout | undefined;
  private ended: Promise<unknown> = Promise.resolve();

  constructor(private readonly parts: BodyGuardParts) {}

  /** Watches the browser while `work` has its driver unpack `weight` bytes. */
  async during<T>(weight: number, work: () => Promise<T>): Promise<T> {
    if (this.running === 0) {
      this.asked = 0;
      this.before = this.memory();
      this.timer = setInterval(() => {
        this.look();
      }, LOOK_MS);
      this.timer.unref();
    }
    this.running += 1;
    this.asked += weight;
    try {
      return await work();
    } finally {
      this.running -= 1;
      if (this.running === 0) {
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
    const allowed = base + each * Math.min(this.asked, most);
    if (now === null || this.before === null || now - this.before <= allowed) {
      return;
    }
    clearInterval(this.timer);
    this.parts.log.warn(
      { persona_id: this.parts.personaId, bytes: now - this.before, asked_bytes: this.asked },
      'a body takes far more memory than its size: the browser is ended',
    );
    this.ended = this.parts.process.kill().catch(() => undefined);
  }
}
