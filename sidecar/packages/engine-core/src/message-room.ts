import type { Readable } from 'node:stream';

/** How much the unfinished messages of all browsers may have together. */
export interface RoomLimits {
  /** Past so many bytes only one browser goes on with a large message at a time. */
  readonly together: number;
  /** A message up to this never waits. */
  readonly small: number;
  /** How long the one that goes on may send nothing before it is another's turn. */
  readonly silentMs: number;
}

/**
 * The limits of all browsers' messages together. One message may have 192
 * MiB ({@link MESSAGE_LIMITS}); three at one time would have three times
 * that, and each again as a string once it ended.
 */
export const ROOM_LIMITS: RoomLimits = {
  together: 192_000_000,
  small: 16_000_000,
  silentMs: 5000,
};

/** One browser in the room. */
export interface RoomPlace {
  /** Says how many bytes of a message without its end the browser sent. */
  readonly has: (bytes: number) => void;
  /** Takes the browser out of it, for good: it waits for no other, and none for it. */
  readonly leave: () => void;
}

interface Member {
  readonly pipe: Readable;
  bytes: number;
  paused: boolean;
  /** Its place in the line, once it waited: the lowest is next. */
  line: number;
}

/**
 * The room the messages of all browsers share while they come in. A pipe is
 * read as fast as its browser writes, and its driver keeps what came until
 * the message ends. Once all of them together have more than the limit, only
 * one large message is read on, the longest first, and the others' pipes
 * wait: their browsers wait in turn as they write. None is lost.
 */
export class MessageRoom {
  private readonly members = new Set<Member>();
  /** Whose large message is read on, while the others wait. */
  private holder: Member | null = null;
  private lines = 0;
  private silence: NodeJS.Timeout | null = null;

  constructor(private readonly limits: RoomLimits = ROOM_LIMITS) {}

  /** Lets a browser's pipe in. */
  enter(pipe: Readable): RoomPlace {
    const member: Member = { pipe, bytes: 0, paused: false, line: Infinity };
    this.members.add(member);
    return {
      has: (bytes) => {
        if (!this.members.has(member)) {
          return;
        }
        member.bytes = bytes;
        if (member === this.holder) {
          this.silence?.refresh();
        }
        this.settle();
      },
      leave: () => {
        if (this.members.delete(member)) {
          this.goOn(member);
          this.settle();
        }
      },
    };
  }

  private settle(): void {
    let together = 0;
    for (const { bytes } of this.members) {
      together += bytes;
    }
    const large =
      together > this.limits.together
        ? [...this.members].filter(({ bytes }) => bytes > this.limits.small)
        : [];
    if (large.length < 2) {
      this.holder = null;
      if (this.silence !== null) {
        clearTimeout(this.silence);
        this.silence = null;
      }
      for (const member of this.members) {
        this.goOn(member);
        member.line = Infinity;
      }
      return;
    }
    if (this.holder === null || !large.includes(this.holder)) {
      // Who waited longest; at first, whose message is the longest.
      large.sort((a, b) => (a.line === b.line ? b.bytes - a.bytes : a.line - b.line));
      this.holder = large[0] ?? null;
      this.silence?.refresh();
      if (this.holder !== null) {
        // Should it lose its turn, it stands at the end.
        this.holder.line = Infinity;
      }
    }
    for (const member of large) {
      if (member === this.holder) {
        this.goOn(member);
      } else if (!member.paused) {
        member.paused = true;
        member.line = this.lines += 1;
        member.pipe.pause();
      }
    }
    this.silence ??= setTimeout(() => {
      this.passOn();
    }, this.limits.silentMs).unref();
  }

  /** The one that goes on sent nothing for long: it waits now, behind the others. */
  private passOn(): void {
    this.silence = null;
    this.holder = null;
    this.settle();
  }

  private goOn(member: Member): void {
    if (member.paused) {
      member.paused = false;
      member.pipe.resume();
    }
  }
}
