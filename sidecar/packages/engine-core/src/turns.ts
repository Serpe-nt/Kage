/** One who waits for a turn. */
interface Waiting {
  readonly weight: number;
  begin(): void;
}

/**
 * Lets work go on side by side as long as its weights together stay within a
 * limit, in the order it came. Work heavier than the limit goes alone.
 */
export class Turns {
  private taken = 0;
  private readonly waiting: Waiting[] = [];

  /**
   * @param limit what the turns under way weigh together at most.
   * @param holdMs how long one is held at most: it is given back then,
   *   whether its work ended or not, so that work that never ends stops
   *   nobody else's.
   */
  constructor(
    private readonly limit: number,
    private readonly holdMs: number,
  ) {}

  /**
   * Waits for a turn.
   *
   * @param signal ends the wait.
   * @returns gives the turn back, once however often it is called; `null`
   *   where the signal came first.
   */
  take(weight: number, signal: AbortSignal): Promise<(() => void) | null> {
    if (signal.aborted) {
      return Promise.resolve(null);
    }
    return new Promise((resolve) => {
      const gaveUp = () => {
        this.waiting.splice(this.waiting.indexOf(entry), 1);
        resolve(null);
        // It may have kept a lighter one behind it waiting.
        this.next();
      };
      const entry: Waiting = {
        weight: Math.min(weight, this.limit),
        begin: () => {
          signal.removeEventListener('abort', gaveUp);
          resolve(this.begin(entry.weight));
        },
      };
      signal.addEventListener('abort', gaveUp, { once: true });
      this.waiting.push(entry);
      this.next();
    });
  }

  /** Begins every turn there is room for, never one before another that came first. */
  private next(): void {
    for (;;) {
      const first = this.waiting[0];
      if (first === undefined || this.taken + first.weight > this.limit) {
        return;
      }
      this.waiting.shift();
      first.begin();
    }
  }

  private begin(weight: number): () => void {
    this.taken += weight;
    let held = true;
    const giveBack = () => {
      if (held) {
        held = false;
        clearTimeout(timer);
        this.taken -= weight;
        this.next();
      }
    };
    const timer = setTimeout(giveBack, this.holdMs);
    timer.unref();
    return giveBack;
  }
}
