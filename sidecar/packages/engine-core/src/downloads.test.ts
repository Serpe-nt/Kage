import { existsSync } from 'node:fs';
import { appendFile, mkdtemp, readdir, rename, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { Downloads, shownName, type SavedFile } from './downloads.js';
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

const keeper = (unasked = 1000) => {
  const downloads = new Downloads(log, unasked);
  open.push(downloads);
  return downloads;
};

/** A file as a browser saves it: written beside its place, moved there when whole, gone when given up. */
const saving = (url = AT, name = 'report.csv') => {
  const whole = path.join(root, `guid-${String((drawn += 1))}`);
  const partial = `${whole}.crdownload`;
  let settle: (came: boolean) => void = () => undefined;
  const ended = new Promise<boolean>((resolve) => (settle = resolve));
  const file = {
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
    const reading = downloads.read(AT, soon());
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
    const cut = await downloads.read(AT, soon());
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
    expect(await downloads.read(AT, soon())).toEqual({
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
      const read = await downloads.read(AT, leaves ? soon() : Date.now() + 1, caller.signal);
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
    expect(await downloads.read(AT, soon())).toMatchObject({ data: null, why: 'download_failed' });
    vi.useFakeTimers();
    try {
      const held = downloads.read('https://files.example.org/held', Date.now() + 60_000);
      await vi.advanceTimersByTimeAsync(6000);
      expect(await held).toEqual({ data: null, why: 'download_held', name: null });
    } finally {
      vi.useRealTimers();
    }
    const nowhere = { ...saving('https://files.example.org/nowhere'), places: [] };
    downloads.began(nowhere);
    await nowhere.write('0');
    await nowhere.finish();
    expect(await downloads.read(nowhere.url, soon())).toMatchObject({
      data: null,
      why: 'not_kept',
    });
  });

  it('lets the files nobody waits for go on up to the limit, and keeps none of them', async () => {
    const downloads = keeper(5);
    downloads.begin(5);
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

  it('keeps a few files of one request at most', async () => {
    const downloads = keeper();
    downloads.begin(100);
    const files = Array.from({ length: 6 }, (_, at) =>
      saving(`https://files.example.org/${String(at)}`),
    );
    for (const file of files) {
      await file.write('x');
      downloads.began(file);
      await file.finish();
    }
    await vi.waitFor(async () => {
      expect(await onDisk()).toHaveLength(4);
    });
    expect(await downloads.read(files[0]?.url ?? '', soon())).toMatchObject({ bytes: 1 });
  });

  it('reads the file at the driver’s place and nothing a link there leads to', async () => {
    const downloads = keeper();
    downloads.begin(100);
    const secret = path.join(root, 'secret');
    await writeFile(secret, 'not the site’s');
    const file = saving(AT, '../../secret');
    await symlink(secret, file.places[0] ?? '');
    downloads.began({ ...file, ended: Promise.resolve(true) });
    expect(await downloads.read(AT, soon())).toEqual({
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
