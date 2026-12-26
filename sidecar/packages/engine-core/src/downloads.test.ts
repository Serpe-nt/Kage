import { existsSync } from 'node:fs';
import {
  appendFile,
  mkdir,
  mkdtemp,
  readdir,
  rename,
  rm,
  symlink,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { dropLeftDownloadDirs, makeDownloadDir } from './download-dir.js';
import { Downloads, shownName, type DownloadBounds, type SavedFile } from './downloads.js';
import type { EngineLog } from './engine.js';

const log = {
  info: vi.fn(),
  warn: vi.fn(),
  error: vi.fn(),
  debug: vi.fn(),
} as unknown as EngineLog;
const AT = 'https://files.example.org/report';

let root = '';
let drawn = 0;
const open: Downloads[] = [];

beforeEach(async () => {
  root = await mkdtemp(path.join(tmpdir(), 'kage-downloads-test-'));
  drawn = 0;
});
afterEach(async () => {
  await Promise.all(open.splice(0).map((downloads) => downloads.close()));
  await rm(root, { recursive: true, force: true });
});

const keeper = (bounds: Partial<DownloadBounds> = { each: 1000 }) => {
  const downloads = new Downloads(log, null, bounds);
  open.push(downloads);
  return downloads;
};

/** The file at an address, as a request asks for the one it was answered with. */
const at = (address: string, id: string | null = null) => ({ address, id: () => id });

/** A file as a browser saves it: written beside its place, moved there when whole, gone when given up. */
const saving = (url = AT, name = 'report.csv') => {
  const id = `guid-${String((drawn += 1))}`;
  const whole = path.join(root, id);
  const partial = `${whole}.crdownload`;
  let settle: (came: boolean) => void = () => undefined;
  const ended = new Promise<boolean>((resolve) => (settle = resolve));
  const file = {
    id,
    url,
    name,
    places: [whole, partial],
    ended,
    cancels: 0,
    cancel: async () => {
      file.cancels += 1;
      await rm(partial, { force: true });
      settle(false);
    },
    write: (bytes: string) => appendFile(partial, bytes),
    finish: async () => {
      await rename(partial, whole);
      settle(true);
    },
    breakOff: () => {
      settle(false);
    },
  } satisfies SavedFile & Record<string, unknown>;
  return file;
};
const soon = () => Date.now() + 10_000;
const onDisk = () => readdir(root);

describe('the files a browser saves (F225)', () => {
  it('gives the file that answered whole, and removes it when the request is over', async () => {
    const downloads = keeper();
    downloads.begin(10);
    const file = saving(`${AT}#part`);
    await file.write('01234');
    downloads.began(file);
    const reading = downloads.read(at(AT), soon());
    await file.write('56789');
    await file.finish();
    expect(await reading).toEqual({
      data: Buffer.from('0123456789'),
      bytes: 10,
      name: 'report.csv',
    });
    expect(await onDisk()).toHaveLength(1);
    await downloads.end();
    expect(await onDisk()).toEqual([]);
    expect(downloads.size).toBe(0);
    expect(file.cancels).toBe(0);
  });

  it('cuts one that is longer than the limit where it stands, whether it ends or never does', async () => {
    const downloads = keeper();
    downloads.begin(4);
    const endless = saving();
    await endless.write('0123456');
    downloads.began(endless);
    const cut = await downloads.read(at(AT), soon());
    expect(cut).toEqual({ data: Buffer.from('01234'), bytes: 7, name: 'report.csv' });
    expect(endless.cancels).toBe(1);
    // Nothing of it stays on the disk even before the request is over.
    await vi.waitFor(async () => {
      expect(await onDisk()).toEqual([]);
    });
    await downloads.end();
    downloads.begin(4);
    const quick = saving();
    await quick.write('abcdefgh');
    await quick.finish();
    downloads.began(quick);
    expect(await downloads.read(at(AT), soon())).toEqual({
      data: Buffer.from('abcde'),
      bytes: 8,
      name: 'report.csv',
    });
    await downloads.end();
    expect(await onDisk()).toEqual([]);
    expect(downloads.size).toBe(0);
  });

  it('gives up the file of a request whose time is over or whose caller left', async () => {
    for (const leaves of [false, true]) {
      const downloads = keeper();
      downloads.begin(100);
      const file = saving();
      await file.write('012');
      downloads.began(file);
      const caller = new AbortController();
      if (leaves) {
        caller.abort();
      }
      const read = await downloads.read(at(AT), leaves ? soon() : Date.now() + 1, caller.signal);
      expect(read).toEqual({ data: null, why: 'timeout', name: 'report.csv' });
      await downloads.end();
      expect(file.cancels).toBe(1);
      expect(await onDisk()).toEqual([]);
      expect(downloads.size).toBe(0);
    }
  });

  it('says why a file did not come: broken off, held back, or its place unknown', async () => {
    const downloads = keeper();
    downloads.begin(100);
    const broken = saving();
    await broken.write('012');
    downloads.began(broken);
    broken.breakOff();
    expect(await downloads.read(at(AT), soon())).toMatchObject({ data: null, why: 'failed' });
    vi.useFakeTimers();
    try {
      const held = downloads.read(at('https://files.example.org/held'), Date.now() + 60_000);
      await vi.advanceTimersByTimeAsync(6000);
      expect(await held).toEqual({ data: null, why: 'download_held', name: null });
    } finally {
      vi.useRealTimers();
    }
    const nowhere = { ...saving('https://files.example.org/nowhere'), places: [] };
    downloads.began(nowhere);
    await nowhere.write('0');
    await nowhere.finish();
    expect(await downloads.read(at(nowhere.url), soon())).toMatchObject({
      data: null,
      why: 'not_kept',
    });
  });

  it('lets the files nobody waits for go on up to the limit, and keeps none of them', async () => {
    const downloads = keeper({ each: 5 });
    downloads.begin(2);
    const other = saving('https://files.example.org/frame');
    await other.write('012');
    downloads.began(other);
    await downloads.end();
    // The request is over: the browser goes on saving, as for a person.
    expect(other.cancels).toBe(0);
    await other.write('34');
    await other.finish();
    await vi.waitFor(async () => {
      expect(await onDisk()).toEqual([]);
      expect(downloads.size).toBe(0);
    });
    // One that begins between requests, and never ends.
    const endless = saving('https://files.example.org/endless');
    await endless.write('0123456789');
    downloads.began(endless);
    await vi.waitFor(async () => {
      expect(endless.cancels).toBe(1);
      expect(await onDisk()).toEqual([]);
      expect(downloads.size).toBe(0);
    });
  });

  it('holds another file to the fixed limit, never to what the request asks for', async () => {
    const downloads = keeper({ each: 1000 });
    // The caller wants three bytes of a page.
    downloads.begin(3);
    const frame = saving('https://files.example.org/frame');
    await frame.write('x'.repeat(900));
    downloads.began(frame);
    const answer = saving();
    await answer.write('0123456');
    downloads.began(answer);
    expect(await downloads.read(at(AT, answer.id), soon())).toMatchObject({ bytes: 7 });
    expect(answer.cancels).toBe(1);
    await downloads.end();
    expect(frame.cancels).toBe(0);
    // It grows on after the request, up to the limit of its own.
    await frame.write('x'.repeat(200));
    await vi.waitFor(async () => {
      expect(frame.cancels).toBe(1);
      expect(await onDisk()).toEqual([]);
    });
  });

  it('leaves the file of a request that asked for no body to go on as any other', async () => {
    const downloads = keeper({ each: 1000 });
    downloads.begin(3);
    const file = saving();
    await file.write('0123456');
    downloads.began(file);
    const read = await downloads.read(at(AT, file.id), soon(), undefined, false);
    expect(read).toEqual({ data: null, why: 'not_kept', name: 'report.csv' });
    await downloads.end();
    expect(file.cancels).toBe(0);
    expect(await onDisk()).toHaveLength(1);
    await file.finish();
    await vi.waitFor(async () => {
      expect(await onDisk()).toEqual([]);
    });
  });

  it('gives a request no file an earlier one left, though both came from one address', async () => {
    const downloads = keeper({ each: 1000 });
    downloads.begin(100);
    const earlier = saving();
    await earlier.write('earlier');
    downloads.began(earlier);
    await downloads.read(at(AT, earlier.id), soon(), undefined, false);
    await downloads.end();
    downloads.begin(100);
    // Named by its address alone: the earlier one is not taken for it.
    const reading = downloads.read(at(AT), soon());
    await earlier.finish();
    const own = saving();
    await own.write('own');
    downloads.began(own);
    await own.finish();
    expect(await reading).toMatchObject({ data: Buffer.from('own') });
    // Two of one request from one address: the id tells which answered.
    await downloads.end();
    downloads.begin(100);
    const [answer, another] = [saving(), saving()];
    for (const [file, bytes] of [
      [answer, 'the answer'],
      [another, 'another'],
    ] as const) {
      await file.write(bytes);
      downloads.began(file);
      await file.finish();
    }
    expect(await downloads.read(at(AT, answer.id), soon())).toMatchObject({
      data: Buffer.from('the answer'),
    });
  });

  it('holds a file beside the answer to the fixed limit though the request takes more', async () => {
    const downloads = keeper({ each: 20 });
    downloads.begin(1000);
    const answer = saving();
    await answer.write('x'.repeat(100));
    downloads.began(answer);
    const reading = downloads.read(at(AT, answer.id), soon());
    const frame = saving('https://files.example.org/frame');
    await frame.write('x'.repeat(30));
    downloads.began(frame);
    await vi.waitFor(() => {
      expect(frame.cancels).toBe(1);
    });
    expect(answer.cancels).toBe(0);
    await answer.finish();
    expect(await reading).toMatchObject({ bytes: 100 });
  });

  it('says a file never began, not that it came late, where the time is short', async () => {
    const downloads = keeper();
    downloads.begin(100);
    expect(await downloads.read(at(AT), Date.now() + 1)).toMatchObject({ why: 'download_held' });
  });

  it('keeps an eye on a file the browser does not give up, and lets the request end', async () => {
    vi.useFakeTimers();
    try {
      const downloads = keeper();
      downloads.begin(100);
      let settle: (came: boolean) => void = () => undefined;
      const stuck: SavedFile = {
        ...saving(),
        ended: new Promise<boolean>((resolve) => (settle = resolve)),
        cancel: () => new Promise(() => undefined),
      };
      downloads.began(stuck);
      const reading = downloads.read(at(AT, stuck.id), Date.now() + 50);
      await vi.advanceTimersByTimeAsync(100);
      expect(await reading).toMatchObject({ why: 'timeout' });
      const ending = downloads.end();
      await vi.advanceTimersByTimeAsync(1000);
      await ending;
      expect(downloads.worn).toBeNull();
      await vi.advanceTimersByTimeAsync(10_000);
      expect(downloads.worn).toBe('a file was not given up');
      expect(downloads.size).toBe(1);
      settle(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it('bounds how many other files there are and what they hold together, the oldest first', async () => {
    for (const bounds of [
      { each: 1000, most: 3 },
      { each: 1000, together: 30 },
    ]) {
      const downloads = keeper(bounds);
      downloads.begin(1000);
      const answer = saving();
      await answer.write('0'.repeat(500));
      downloads.began(answer);
      const reading = downloads.read(at(AT, answer.id), soon());
      const others: ReturnType<typeof saving>[] = [];
      for (let made = 0; made < 5; made += 1) {
        const file = saving(`https://files.example.org/${String(made)}`);
        await file.write('x'.repeat(10));
        downloads.began(file);
        others.push(file);
      }
      await vi.waitFor(() => {
        expect(others.map((file) => file.cancels)).toEqual([1, 1, 0, 0, 0]);
      });
      // Whole ones count too, until they are gone.
      await others[2]?.finish();
      const last = saving('https://files.example.org/last');
      await last.write('x'.repeat(10));
      downloads.began(last);
      await vi.waitFor(() => {
        expect(existsSync(others[2]?.places[0] ?? '')).toBe(false);
      });
      expect(answer.cancels).toBe(0);
      await answer.finish();
      expect(await reading).toMatchObject({ bytes: 500 });
      await downloads.close();
      expect(await onDisk()).toEqual([]);
    }
  });

  it('holds a file the driver never reports to the same bounds', async () => {
    const directory = path.join(root, 'browser');
    await mkdir(directory);
    const cancelled: string[] = [];
    const downloads = new Downloads(
      log,
      {
        directory,
        cancel: async (id) => {
          cancelled.push(id);
          await rm(path.join(directory, `${id}.crdownload`), { force: true });
        },
      },
      { each: 20, unreportedMs: 1, standsStillMs: 300 },
    );
    open.push(downloads);
    const long = path.join(directory, 'long.crdownload');
    await writeFile(long, 'x'.repeat(10));
    await vi.waitFor(() => {
      expect(downloads.size).toBe(1);
    });
    expect(cancelled).toEqual([]);
    await appendFile(long, 'x'.repeat(20));
    await vi.waitFor(() => {
      expect(cancelled).toEqual(['long']);
    });
    // One that came whole: nothing says so, and it grows no more.
    await writeFile(path.join(directory, 'whole'), 'x');
    await vi.waitFor(
      async () => {
        expect(await readdir(directory)).toEqual([]);
        expect(downloads.size).toBe(0);
      },
      { timeout: 5000 },
    );
    await downloads.close();
    expect(await onDisk()).toEqual([]);
  });

  describe('where only the browser says that a file broke off (F389)', () => {
    const tab = {};
    const watched = async (brokeOff: () => Promise<object | null>) => {
      const directory = await mkdtemp(path.join(root, 'browser-'));
      const downloads = new Downloads(
        log,
        { directory, cancel: () => Promise.resolve(), brokeOff },
        { each: 1000, quietMs: 50 },
      );
      open.push(downloads);
      return downloads;
    };

    it('ends the file a request waits for', async () => {
      const downloads = await watched(() => Promise.resolve(tab));
      downloads.begin(100);
      const file = saving();
      await file.write('012');
      downloads.began(file);
      expect(await downloads.read(at(AT), soon())).toEqual({
        data: null,
        why: 'failed',
        name: 'report.csv',
      });
      expect(file.cancels).toBe(1);
    });

    it('takes the message an earlier file left in the tab for none of a later file’s', async () => {
      // Of a file that was seen to break off, and of one whose time was over before.
      for (const time of [10_000, 20]) {
        let shows: object = {};
        const downloads = await watched(() => Promise.resolve(shows));
        const next = async (until: number) => {
          downloads.begin(100);
          const file = saving();
          await file.write('012');
          downloads.began(file);
          return { file, read: downloads.read(at(AT), Date.now() + until) };
        };
        const first = await next(time);
        expect(await first.read).toMatchObject({ why: time === 20 ? 'timeout' : 'failed' });
        await downloads.end();
        // The same tab: this one only pauses.
        const second = await next(10_000);
        await new Promise((resolve) => setTimeout(resolve, 600));
        await second.file.finish();
        expect((await second.read).data?.toString()).toBe('012');
        await downloads.end();
        // Another tab has a message of its own.
        shows = {};
        const third = await next(10_000);
        expect(await third.read).toMatchObject({ why: 'failed' });
        await downloads.close();
      }
    });

    it('ends a later file although one of a tab that is gone never ended (F581)', async () => {
      let shows: object | null = null;
      const downloads = await watched(() => Promise.resolve(shows));
      const next = async () => {
        downloads.begin(100);
        const file = saving();
        await file.write('012');
        downloads.began(file);
        return file;
      };
      const named = await next();
      expect(await downloads.read(at(AT), soon(), undefined, false)).toMatchObject({
        why: 'not_kept',
      });
      await downloads.end();
      // In the same tab the message may be of either.
      shows = {};
      const pauses = await next();
      const read = downloads.read(at(AT), soon());
      await new Promise((resolve) => setTimeout(resolve, 600));
      await pauses.finish();
      expect((await read).data?.toString()).toBe('012');
      await downloads.end();
      // The next request comes at once, in a tab of its own, and so does one after it.
      for (const later of ['the next', 'one more']) {
        downloads.tabReplaced();
        shows = {};
        await next();
        const answer = await downloads.read(at(AT), Date.now() + 3000);
        expect(answer, later).toMatchObject({ why: 'failed' });
        await downloads.end();
      }
      // The first goes on as it may.
      expect([named.cancels, downloads.size]).toEqual([0, 1]);
    });

    it('waits on for one that only stands still, or that the browser said so of once', async () => {
      let asked = 0;
      const downloads = await watched(() => Promise.resolve((asked += 1) % 2 === 1 ? tab : null));
      downloads.begin(100);
      const file = saving();
      await file.write('012');
      downloads.began(file);
      const read = downloads.read(at(AT), soon());
      await vi.waitFor(
        () => {
          expect(asked).toBeGreaterThan(4);
        },
        { timeout: 5000 },
      );
      await file.finish();
      expect((await read).data?.toString()).toBe('012');
      expect(file.cancels).toBe(0);
    });

    it('asks nothing while another file is under way, or none a request waits for', async () => {
      let asked = 0;
      const downloads = await watched(() => {
        asked += 1;
        return Promise.resolve(tab);
      });
      downloads.begin(100);
      const other = saving(`${AT}?other`);
      await other.write('012');
      downloads.began(other);
      // Several looks at a file that is no answer.
      await new Promise((resolve) => setTimeout(resolve, 500));
      expect(asked).toBe(0);
      const answer = saving();
      await answer.write('012');
      downloads.began(answer);
      const read = await downloads.read(at(AT), Date.now() + 600);
      expect(read).toMatchObject({ data: null, why: 'timeout' });
      expect(asked).toBe(0);
      expect([other.cancels, answer.cancels]).toEqual([0, 0]);
    });
  });

  it('removes what a killed sidecar left, and nothing of one that runs', async () => {
    const own = await makeDownloadDir(root);
    const name = (pid: number) => path.join(root, `kage-downloads-${String(pid)}-0123abcd`);
    // Ids no process has: past the largest there may be.
    const left = [name(process.pid), name(2 ** 30)];
    const stays = [own, name(process.ppid), path.join(root, 'kage-downloads-other')];
    for (const directory of [...left, ...stays.slice(1)]) {
      await mkdir(directory);
      await writeFile(path.join(directory, 'a-file'), 'x');
    }
    await dropLeftDownloadDirs(log, root);
    expect((await onDisk()).map((found) => path.join(root, found)).sort()).toEqual(stays.sort());
  });

  it('reads the file at the driver’s place and nothing a link there leads to', async () => {
    const downloads = keeper();
    downloads.begin(100);
    const secret = path.join(root, 'secret');
    await writeFile(secret, 'not the site’s');
    const file = saving(AT, '../../secret');
    await symlink(secret, file.places[0] ?? '');
    downloads.began({ ...file, ended: Promise.resolve(true) });
    expect(await downloads.read(at(AT), soon())).toEqual({
      data: null,
      why: 'not_kept',
      name: '../../secret',
    });
    await downloads.end();
    expect(existsSync(secret)).toBe(true);
    expect(await onDisk()).toEqual(['secret']);
  });

  it('has nothing left once the browser is gone', async () => {
    const downloads = keeper();
    downloads.begin(100);
    const file = saving();
    await file.write('012');
    downloads.began(file);
    await downloads.close();
    expect(await onDisk()).toEqual([]);
    expect(downloads.size).toBe(0);
  });

  it('shows a file’s name as text', () => {
    expect(shownName('a\r\n\u001b[2Jb\u202egpj.exe')).toBe('a[2Jbgpj.exe');
    expect(shownName('\n\u200f')).toBeNull();
    expect(shownName('')).toBeNull();
    expect(shownName('\ud800x')).toBe('x');
    expect(shownName('é'.repeat(300))).toHaveLength(255);
    const smiles = shownName(`x${'😀'.repeat(200)}`) ?? '';
    expect(smiles).toHaveLength(255);
    expect(smiles.endsWith('😀')).toBe(true);
  });
});
