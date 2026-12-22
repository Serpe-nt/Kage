import { MAX_CONSOLE_TEXT_LENGTH, MAX_URL_LENGTH, type ConsoleEntry } from '@kage/contract';

import { keptText } from './page-text.js';

/** Most entries kept; older ones are dropped. */
const LIMIT = 4000;
/** Most characters of all kept entries together; older entries are dropped. */
const TEXT_LIMIT = 8_000_000;

/** A stretch of a context's log: the entries from one mark to another, or to its end. */
export interface LogSpan {
  readonly from: number;
  to: number;
}

const sizeOf = (entry: ConsoleEntry) => entry.text.length + (entry.url?.length ?? 0);

/**
 * The log entries of one context. An operation notes a mark when it starts
 * and later asks for everything since: entries are counted over the whole
 * life of the context, so dropping old ones never shifts a mark.
 */
export class ConsoleLog {
  private readonly entries: ConsoleEntry[] = [];
  private dropped = 0;
  private size = 0;

  /** Keeps an entry: its text and its address up to what the contract says of them. */
  add(entry: ConsoleEntry): void {
    const kept = {
      ...entry,
      text: keptText(entry.text, MAX_CONSOLE_TEXT_LENGTH),
      url: entry.url === null ? null : keptText(entry.url, MAX_URL_LENGTH),
    };
    this.entries.push(kept);
    this.size += sizeOf(kept);
    if (this.entries.length > LIMIT || this.size > TEXT_LIMIT) {
      let excess = 0;
      while (this.entries.length - excess > LIMIT / 2 || this.size > TEXT_LIMIT / 2) {
        const old = this.entries[excess];
        this.size -= old === undefined ? 0 : sizeOf(old);
        excess += 1;
      }
      this.entries.splice(0, excess);
      this.dropped += excess;
    }
  }

  /** How many entries were ever added. */
  mark(): number {
    return this.dropped + this.entries.length;
  }

  /** The entries added after a mark, up to another, that are still kept. */
  since(mark: number, to = Number.POSITIVE_INFINITY): ConsoleEntry[] {
    return this.entries.slice(Math.max(0, mark - this.dropped), Math.max(0, to - this.dropped));
  }
}
