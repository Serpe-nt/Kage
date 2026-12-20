import { readFileSync, readdirSync } from 'node:fs';

/** How often the processes are looked at while some are to end. */
const LOOK_MS = 20;

/**
 * The processes of a Firefox that hold no page, by the name each gives
 * itself. Any other may hold one, one of a name not known here too.
 */
const WITHOUT_PAGES: ReadonlySet<string> = new Set([
  'forkserver',
  'Socket Process',
  'WebExtensions',
  'RDD Process',
  'Utility Process',
  'GPU Process',
  'Privileged Cont',
  // Of service workers alone. This build has none: theirs are `Web Content`.
  'Isolated Servic',
  'Chroot Helper',
]);

/** The ones that hold pages, and may be ended: shared by tabs, or of a cross-origin isolated page. */
const OF_PAGES: ReadonlySet<string> = new Set(['Web Content', 'Isolated Web Co']);

/** A process; its number alone may be another's once it ended. */
export interface PageProcess {
  readonly pid: number;
  /** When it started, in the system's own count. */
  readonly started: string;
  /** The name it gives itself. */
  readonly name: string;
}

const same = (one: PageProcess) => (other: PageProcess) =>
  one.pid === other.pid && one.started === other.started;

/**
 * The processes of one browser that hold pages (F262), as the system lists
 * them. Firefox gives a tab a process that has no tab yet, a new one where
 * there is none, while fewer than `dom.ipc.processCount` (8) run, and starts
 * none ahead (`dom.ipc.processPrelaunch.enabled` is off in this build). A
 * process ends once its last tab closed, unless a service worker or a script
 * holds it. A print begins in the process of its page: one that ended begins
 * none.
 */
export class PageProcesses {
  /** Whether a process is the browser's, by its number and start. */
  private known = new Map<string, boolean>();
  private readonly marker: string;

  /**
   * @param printDir the browser's print directory: the `TMPDIR` it was started with, and hands on to every process of its own.
   */
  constructor(printDir: string) {
    this.marker = `TMPDIR=${printDir}`;
  }

  /** The processes that may hold a page now. */
  now(): readonly PageProcess[] {
    const all = new Map(
      readdirSync('/proc')
        .filter((name) => /^\d+$/.test(name))
        .flatMap((name) => {
          const found = look(Number(name));
          return found === null ? [] : [[found.pid, found] as const];
        }),
    );
    const known = new Map<string, boolean>();
    const own = (process: Found): boolean => {
      const key = `${String(process.pid)} ${process.started}`;
      let is = known.get(key) ?? this.known.get(key);
      if (is === undefined) {
        const parent = all.get(process.parent);
        is = this.marked(process.pid) || (parent !== undefined && own(parent));
      }
      known.set(key, is);
      return is;
    };
    const mine = [...all.values()].filter(own);
    this.known = known;
    // The browser itself is the one no other of them started.
    return mine.filter(
      ({ parent, name }) => mine.some(({ pid }) => pid === parent) && !WITHOUT_PAGES.has(name),
    );
  }

  /** Those that are there now and not in `before`. */
  since(before: readonly PageProcess[]): readonly PageProcess[] {
    return this.now().filter((process) => !before.some(same(process)));
  }

  /**
   * Waits until one process is left, which is none of `before`: the fresh
   * tab's. Those of `before` that stay for `graceMs` are ended. Whether it
   * came to that.
   */
  async outlive(
    before: readonly PageProcess[],
    graceMs: number,
    ended: (process: PageProcess) => void,
  ): Promise<boolean> {
    if (await this.onlyNew(before, graceMs)) {
      return true;
    }
    for (const left of this.now().filter((process) => before.some(same(process)))) {
      if (OF_PAGES.has(left.name)) {
        ended(left);
        try {
          process.kill(left.pid, 'SIGKILL');
        } catch {
          // It ended by itself.
        }
      }
    }
    return this.onlyNew(before, graceMs);
  }

  private async onlyNew(before: readonly PageProcess[], ms: number): Promise<boolean> {
    const until = performance.now() + ms;
    for (;;) {
      const [only, another] = this.now();
      if (only !== undefined && another === undefined && !before.some(same(only))) {
        return true;
      }
      if (performance.now() >= until) {
        return false;
      }
      await new Promise((resolve) => setTimeout(resolve, LOOK_MS));
    }
  }

  private marked(pid: number): boolean {
    try {
      return readFileSync(`/proc/${String(pid)}/environ`, 'latin1')
        .split('\0')
        .includes(this.marker);
    } catch {
      return false;
    }
  }
}

interface Found extends PageProcess {
  readonly parent: number;
}

/** What the system says of a process; `null` for one that ended. */
function look(pid: number): Found | null {
  let stat: string;
  try {
    stat = readFileSync(`/proc/${String(pid)}/stat`, 'latin1');
  } catch {
    return null;
  }
  // The name may hold anything, a bracket too: the last one ends it.
  const end = stat.lastIndexOf(')');
  const fields = stat.slice(end + 2).split(' ');
  const [state = 'X', parent = '0'] = fields;
  // One that ended stays listed until its parent asked for it.
  return 'ZX'.includes(state)
    ? null
    : {
        pid,
        name: stat.slice(stat.indexOf('(') + 1, end),
        parent: Number(parent),
        started: fields[19] ?? '',
      };
}
