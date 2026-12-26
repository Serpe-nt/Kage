import { EventEmitter } from 'node:events';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { gzipSync } from 'node:zlib';

import { silentLog, Turns } from '@kage/engine-core';
import type { Page, Response } from 'playwright-core';
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';

import { DoubtedSites } from './body-guard.js';
import { BoundedBodies, sizeOf } from './bounded-body.js';
import { answerKeys, cacheKeys, entryFileName } from './cache-entry.js';

/** Limits of a few kilobytes. */
const LIMITS = { small: 100, whole: 8000, uncached: 16_000, together: 16_000 };
const SHOWN = 'https://www.example.org/';
const API = 'https://api.example.net/items';

let dir: string;
beforeAll(async () => {
  dir = await mkdtemp(path.join(tmpdir(), 'kage-bodies-'));
});
afterAll(async () => {
  await rm(dir, { recursive: true, force: true });
});

/** An entry of Firefox's cache: its data, a hash per chunk, the header, the key, the data's length. */
async function keep(entries: string, key: string, data: Buffer, date = 'today'): Promise<void> {
  const header = Buffer.alloc(32);
  header.writeUInt32BE(4, 0);
  header.writeUInt32BE(key.length, 24);
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length);
  await mkdir(entries, { recursive: true });
  await writeFile(
    path.join(entries, entryFileName(key)),
    Buffer.concat([
      data,
      Buffer.alloc(4 + Math.ceil(data.length / (256 * 1024)) * 2),
      header,
      Buffer.from(`${key}\0request-method\0GET\0response-head\0HTTP/1.1 200 OK\r\n`, 'latin1'),
      Buffer.from(`Date: ${date}\r\nX-Other: 1\r\n\0`, 'latin1'),
      length,
    ]),
  );
}

interface Answer {
  readonly url?: string;
  readonly packed: number;
  readonly coding?: string;
  readonly cache?: string;
  readonly method?: string;
  readonly status?: number;
  readonly navigation?: boolean;
  /** What a service worker answered. */
  readonly worker?: boolean;
  /** What broke off. */
  readonly failed?: boolean;
  /** What its head says of its time, and whether the browser's cache gave it. */
  readonly date?: string;
  readonly cached?: boolean;
  /** How many ms before now it began, where not one second. */
  readonly ago?: number;
  /** The request it was sent on from. */
  readonly from?: { url(): string; redirectedFrom(): unknown };
}

/** A tab as the driver has it, whose page tells the sizes given. */
function tab(entries: string, limits = LIMITS, turns = new Turns(limits.together, 60_000)) {
  const warn = vi.fn();
  const page = Object.assign(new EventEmitter(), {
    mainFrame: () => frame,
    context: () => ({ cookies: () => Promise.resolve([]) }),
  });
  /** What the browser tells of its answers, by address: length as sent, and unpacked. */
  const told = new Map<string, [number, number][]>();
  const state = {
    document: null as [string, number, number] | null,
    answers: true,
    origin: 'https://www.example.org',
  };
  const evaluated: string[] = [];
  const frame = {
    _eventEmitter: new EventEmitter(),
    url: () => SHOWN,
    page: () => page,
    evaluate: (expression: string): Promise<unknown> => {
      evaluated.push(expression);
      if (!state.answers) {
        return new Promise(() => undefined);
      }
      if (expression.includes("getEntriesByType('navigation')")) {
        return Promise.resolve(state.document);
      }
      const asked = /^globalThis\.kageAnswers\?\.\((".*"), (\d+)\)/.exec(expression);
      if (asked === null) {
        return Promise.resolve(undefined);
      }
      const list = told.get(JSON.parse(asked[1] ?? '""') as string) ?? [];
      const packed = Number(asked[2]);
      return Promise.resolve([
        list.filter(([sent]) => sent === packed).map(([, size]) => size),
        list.length,
        list.filter(([sent]) => sent === 0).length,
        state.origin,
      ]);
    },
  };
  const guarded: number[] = [];
  /** What happens while the driver unpacks a body: the guard may end the browser. */
  const doubted = new DoubtedSites();
  const during = {
    ends: false,
    doubt: () => {
      doubted.add(['www.example.org']);
    },
  };
  const bodies = new BoundedBodies({
    cacheEntries: entries,
    turns,
    guard: {
      during: (weight, work, ends) => {
        guarded.push(weight);
        if (during.ends) {
          ends?.();
        }
        return work();
      },
    },
    doubted,
    log: { ...silentLog, warn },
    limits,
    sizeMs: 300,
  });
  bodies.hear(page as unknown as Page);
  let requests = 0;
  const answer = (made: Answer) => {
    requests += 1;
    const requestId = String(requests);
    const startTime = Date.now() - (made.ago ?? 1000) + requests;
    bodies.heard({
      method: 'Network.requestWillBeSent',
      params: { requestId, url: made.url ?? API, method: made.method ?? 'GET' },
    });
    bodies.heard({
      method: 'Network.responseReceived',
      params: {
        requestId,
        fromCache: made.cached === true,
        headers: [{ name: 'date', value: made.date ?? 'today' }],
        timing: { startTime: startTime * 1000 },
      },
    });
    const body = vi.fn(() => Promise.resolve(Buffer.alloc(5, 'd')));
    const response = {
      url: () => made.url ?? API,
      status: () => made.status ?? 200,
      headers: () => ({
        ...(made.coding === undefined ? {} : { 'content-encoding': made.coding }),
        ...(made.cache === undefined ? {} : { 'cache-control': made.cache }),
      }),
      request: () => request,
      fromServiceWorker: () => made.worker === true,
      body,
    };
    const request = {
      url: response.url,
      method: () => made.method ?? 'GET',
      timing: () => ({ startTime }),
      resourceType: () => (made.navigation === true ? 'document' : 'fetch'),
      isNavigationRequest: () => made.navigation === true,
      frame: () => frame,
      redirectedFrom: () => made.from ?? null,
      response: () => Promise.resolve(response),
      failure: () => (made.failed === true ? { errorText: 'reset' } : null),
      sizes: vi.fn(() => Promise.resolve({ responseBodySize: made.packed })),
    };
    return { response: response as unknown as Response, request, body };
  };
  return { bodies, during, doubted, guarded, page, frame, told, state, evaluated, warn, answer };
}

describe('the size of an answer unpacked', () => {
  it('is the largest of those it may be, and unknown where one of them is no size', () => {
    expect(sizeOf([10, 300, 20], 5)).toBe(300);
    expect(sizeOf([], 5)).toBeNull();
    // Another site's answer that hides it; a coding the browser did not undo.
    expect(sizeOf([300, 0], 5)).toBeNull();
    expect(sizeOf([300, 5], 5)).toBeNull();
  });
});

describe('the keys of an answer to a script', () => {
  it('are of the site the tab shows, with the marks Camoufox 156 writes', () => {
    const keys = answerKeys(
      'http://api.other.localhost:39283/d/cors?cache=max-age%3D600#x',
      'http://fixture.localhost:39283/page',
    );
    const site = 'O^partitionKey=%28http%2Cfixture.localhost%29,';
    const address = ':http://api.other.localhost:39283/d/cors?cache=max-age%3D600';
    for (const mark of ['', 'a,', '~FETCH,', 'a,~FETCH,']) {
      expect(keys).toContain(`${site}${mark}${address}`);
    }
    expect(keys.some((key) => key.includes('other.localhost%29'))).toBe(false);
    expect(answerKeys(API, 'about:blank').every((key) => key.endsWith(`:${API}`))).toBe(true);
    expect(answerKeys(API, 'no address')).toEqual([]);
  });
});

describe('a body read with bounded memory', () => {
  const plain = Buffer.from('an ordinary line of a log\n'.repeat(4000));
  const packed = gzipSync(plain);
  let entries: string;
  let count = 0;
  beforeEach(() => {
    entries = path.join(dir, String((count += 1)));
  });

  it('is asked of the browser where it was not packed, or can be no larger than the limit', async () => {
    const { bodies, answer, evaluated, warn } = tab(entries);
    for (const made of [
      { packed: 9_000_000 },
      { packed: 7, coding: 'gzip' },
      { packed: 7, coding: 'identity' },
      // No decoder here, and none in the driver: the browser undid it itself.
      { packed: 900, coding: 'dcb' },
    ]) {
      const { response, body } = answer(made);
      expect(await bodies.read(response, 100)).toEqual({ body: Buffer.alloc(5, 'd'), size: 5 });
      expect(body).toHaveBeenCalledOnce();
    }
    expect(evaluated.some((expression) => expression.includes('kageAnswers?.'))).toBe(false);
    expect(warn).not.toHaveBeenCalled();
  });

  it('is asked of the browser where the browser says that it is small', async () => {
    const { bodies, answer, told } = tab(entries);
    told.set(API, [[900, 8000]]);
    const { response, body } = answer({ packed: 900, coding: 'br' });
    expect(await bodies.read(response, 100)).toMatchObject({ size: 5 });
    expect(body).toHaveBeenCalledOnce();
  });

  it('is read from the cache up to the limit where it is larger, with its true size', async () => {
    const { bodies, answer, told } = tab(entries);
    told.set(API, [[packed.length, plain.length]]);
    const key = answerKeys(API, SHOWN).find((each) => each.includes('a,~FETCH,')) ?? '';
    await keep(entries, key, packed);
    const { response, body } = answer({ packed: packed.length, coding: 'gzip' });
    expect(await bodies.read(response, 1000)).toEqual({
      body: plain.subarray(0, 1000),
      size: plain.length,
    });
    // The whole of it where the limit has room.
    const again = await bodies.read(response, plain.length);
    expect(again?.size).toBe(plain.length);
    expect(plain.equals(again?.body ?? Buffer.alloc(0))).toBe(true);
    expect(body).not.toHaveBeenCalled();
  });

  it('is read from the cache where its size is not known, and says that there is more', async () => {
    const { bodies, answer, warn } = tab(entries);
    await keep(entries, answerKeys(API, SHOWN)[0] ?? '', packed);
    const { response, body } = answer({ packed: packed.length, coding: 'gzip' });
    expect(await bodies.read(response, 1000)).toEqual({
      body: plain.subarray(0, 1000),
      size: 1001,
    });
    expect(body).not.toHaveBeenCalled();
    expect(warn).not.toHaveBeenCalled();
  });

  it('is left out where the entry is of another answer of the address, as long as sent', async () => {
    const key = answerKeys(API, SHOWN)[0] ?? '';
    const made = { packed: packed.length, coding: 'gzip' };
    // Its head says another time.
    const other = tab(entries);
    await keep(entries, key, packed, 'yesterday');
    const { response, body } = other.answer(made);
    expect(await other.bodies.read(response, 1000)).toBeNull();
    expect(body).not.toHaveBeenCalled();
    expect(other.warn).toHaveBeenCalledWith(
      { packed_bytes: packed.length, bytes: null },
      expect.stringContaining('left out'),
    );
    // It says the same, and was there only after the cache had answered.
    await keep(entries, key, packed);
    const cached = tab(entries);
    const late = cached.answer({ ...made, cached: true, ago: 60_000 });
    expect(await cached.bodies.read(late.response, 1000)).toBeNull();
    // One kept for requests with cookies and one for those without say the same.
    await keep(entries, answerKeys(API, SHOWN)[1] ?? '', packed);
    const two = tab(entries);
    expect(await two.bodies.read(two.answer({ ...made, ago: 60_000 }).response, 1000)).toBeNull();
    await rm(path.join(entries, entryFileName(answerKeys(API, SHOWN)[1] ?? '')));
    const one = tab(entries);
    expect(
      await one.bodies.read(one.answer({ ...made, ago: 60_000 }).response, 1000),
    ).not.toBeNull();
    // Two were under way at once, and say the same.
    const both = tab(entries);
    both.answer(made);
    expect(await both.bodies.read(both.answer(made).response, 1000)).toBeNull();
  });

  it('is left out where another takes the place of its entry before it is read', async () => {
    const turns = new Turns(16_000, 60_000);
    const { bodies, answer } = tab(entries, LIMITS, turns);
    const key = answerKeys(API, SHOWN)[0] ?? '';
    await keep(entries, key, packed);
    const giveBack = await turns.take(16_000, new AbortController().signal);
    const { response } = answer({ packed: packed.length, coding: 'gzip' });
    const reading = bodies.read(response, 1000);
    await new Promise((resolve) => setTimeout(resolve, 600));
    await keep(entries, key, packed, 'tomorrow');
    giveBack?.();
    expect(await reading).toBeNull();
  });

  it('is left out where the cache answered and has two of the address, each as long as sent', async () => {
    const made = { packed: packed.length, coding: 'gzip' };
    await keep(entries, answerKeys(API, SHOWN)[0] ?? '', packed);
    // One kept for requests with cookies and one for those without: which of
    // them the cache answered with is not known, whatever their heads say.
    const fromCache = { ...made, cached: true, ago: -1000 };
    await keep(entries, answerKeys(API, SHOWN)[1] ?? '', packed, 'yesterday');
    const either = tab(entries);
    expect(await either.bodies.read(either.answer(fromCache).response, 1000)).toBeNull();
    await rm(path.join(entries, entryFileName(answerKeys(API, SHOWN)[1] ?? '')));
    const sole = tab(entries);
    expect(await sole.bodies.read(sole.answer(fromCache).response, 1000)).not.toBeNull();
  });

  it('longer as sent than the driver keeps is read from the cache, packed or not, and never asked for (F334)', async () => {
    const { bodies, answer, warn } = tab(entries);
    const long = Buffer.alloc(10 * 1024 * 1024 + 1, 'a');
    const url = 'https://www.example.org/long';
    await keep(entries, answerKeys(url, SHOWN)[0] ?? '', long);
    const { response, body } = answer({ url, packed: long.length });
    expect(await bodies.read(response, 100)).toEqual({
      body: long.subarray(0, 100),
      size: long.length,
    });
    expect(warn).not.toHaveBeenCalled();
    const stored = answer({ url, packed: long.length, cache: 'no-store' });
    expect(await bodies.read(stored.response, 100)).toBeNull();
    expect(warn).toHaveBeenCalledExactlyOnceWith(
      { packed_bytes: long.length, bytes: long.length },
      expect.stringContaining('left out'),
    );
    // As long as it keeps: asked for as before.
    const most = answer({ url, packed: long.length - 1, cache: 'no-store' });
    expect(await bodies.read(most.response, 100)).toMatchObject({ size: 5 });
    expect([body, stored.body].flatMap((each) => each.mock.calls)).toEqual([]);
  });

  it('of a document is read under its own site, by its own entry', async () => {
    const { bodies, answer, state, page, frame } = tab(entries);
    const { response, body } = answer({
      url: SHOWN,
      packed: packed.length,
      coding: 'gzip',
      navigation: true,
    });
    page.emit('response', response);
    state.document = [`${SHOWN}#part`, packed.length, 5];
    await keep(entries, cacheKeys(SHOWN)[1] ?? '', packed);
    // The tab shows the document before it still, of the same address and length.
    expect(await bodies.read(response, 10)).toMatchObject({ size: 11 });
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    state.document = [`${SHOWN}#part`, packed.length, plain.length];
    expect(await bodies.read(response, 10)).toEqual({
      body: plain.subarray(0, 10),
      size: plain.length,
    });
    expect(body).not.toHaveBeenCalled();
  });

  it.each([
    { what: 'one not to be stored', kind: { cache: 'private, no-store' } },
    { what: 'the answer to a form', kind: { method: 'POST' } },
  ])(
    'not in the cache is asked of the browser up to a second limit, and left out above it: $what',
    async ({ kind }) => {
      const { bodies, answer, told, warn } = tab(entries);
      const of = (place: string) =>
        answer({ url: `https://www.example.org${place}`, packed: 900, coding: 'zstd', ...kind });
      const [asked, left] = [of('/asked'), of('/left')];
      told.set('https://www.example.org/asked', [[900, 16_000]]);
      told.set('https://www.example.org/left', [[900, 16_001]]);
      expect(await bodies.read(asked.response, 100)).toMatchObject({ size: 5 });
      expect(asked.body).toHaveBeenCalledOnce();
      expect(warn).not.toHaveBeenCalled();
      expect(await bodies.read(left.response, 100)).toBeNull();
      expect(left.body).not.toHaveBeenCalled();
      expect(warn).toHaveBeenCalledExactlyOnceWith(
        { packed_bytes: 900, bytes: 16_001 },
        expect.stringContaining('left out'),
      );
    },
  );

  it('whose size the browser hides, or of a coding it did not undo, is left out', async () => {
    for (const size of [0, 900]) {
      const { bodies, answer, told, warn } = tab(entries);
      told.set(API, [[900, size]]);
      const { response, body } = answer({ packed: 900, coding: 'br', cache: 'no-store' });
      expect(await bodies.read(response, 100)).toBeNull();
      expect(body).not.toHaveBeenCalled();
      expect(warn).toHaveBeenCalledWith({ packed_bytes: 900, bytes: null }, expect.anything());
    }
  });

  it('is not taken for a small one of the same address and length that came before it', async () => {
    const { bodies, answer, told, page } = tab(entries);
    const small = answer({ packed: 900, coding: 'br', cache: 'no-store' });
    page.emit('requestfinished', small.request);
    told.set(API, [[900, 1000]]);
    const large = answer({ packed: 900, coding: 'br', cache: 'no-store' });
    const reading = bodies.read(large.response, 100);
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(large.body).not.toHaveBeenCalled();
    // The browser is done unpacking it only now.
    told.set(API, [
      [900, 1000],
      [900, 900_000],
    ]);
    expect(await reading).toBeNull();
    expect(large.body).not.toHaveBeenCalled();
  });

  it.each<{ what: string; other: Partial<Answer>; tells?: [number, number][] }>([
    // The browser hides both sizes of another site's answer.
    { what: 'one whose size it hides', other: {}, tells: [[0, 0]] },
    { what: 'one that broke off', other: { packed: 5, failed: true } },
    { what: 'one a service worker gave', other: { packed: 5, worker: true } },
    // To `/favicon.ico`: the driver tells nobody what became of it.
    { what: 'a redirect that led nowhere', other: { packed: 0, status: 302 } },
  ])('is not taken for a small one while there is $what', async ({ other, tells = [] }) => {
    const { bodies, answer, told, page } = tab(entries);
    page.emit('requestfinished', answer({ packed: 900, ...other }).request);
    told.set(API, [[900, 1000], ...tells]);
    const { response, body } = answer({ packed: 900, coding: 'br', cache: 'no-store' });
    expect(await bodies.read(response, 100)).toBeNull();
    expect(body).not.toHaveBeenCalled();
  });

  it('is not taken for an answer to OPTIONS, of which the driver tells nobody', async () => {
    const { bodies, answer, told } = tab(entries);
    told.set(API, [[900, 1000]]);
    const read = () => bodies.read(answer({ packed: 900, coding: 'br' }).response, 100);
    const heard = (url: string, ...names: string[]) => {
      const headers = names.map((name) => ({ name, value: '' }));
      const params = { method: 'OPTIONS', url, headers };
      bodies.heard({ method: 'Network.requestWillBeSent', params });
    };
    // The browser's own question before a request is no answer of the page's.
    heard(API, 'Access-Control-Request-Method');
    heard('https://api.example.net/others');
    expect(await read()).toMatchObject({ size: 5 });
    heard(`${API}#part`);
    told.set(API, [
      [900, 1000],
      [900, 1000],
    ]);
    expect(await read()).toBeNull();
  });

  it.each<{ what: string; list: [number, number][]; origin?: string; size: number | null }>([
    { what: 'is unknown while the browser told of one', list: [[900, 1000]], size: null },
    {
      what: 'is known once it told of each',
      list: [
        [500, 700],
        [900, 1000],
      ],
      size: 5,
    },
    {
      what: 'is unknown where it hides one',
      list: [
        [900, 1000],
        [0, 0],
      ],
      size: null,
    },
    {
      what: 'is unknown in a document that has no origin',
      list: [
        [500, 700],
        [900, 1000],
      ],
      origin: 'null',
      size: null,
    },
  ])('beside one of its own origin that broke off $what', async ({ list, origin, size }) => {
    const url = 'https://www.example.org/api';
    const { bodies, answer, told, page, state } = tab(entries);
    state.origin = origin ?? state.origin;
    page.emit('requestfailed', answer({ url, packed: 0, failed: true }).request);
    told.set(url, list);
    const read = await bodies.read(answer({ url, packed: 900, coding: 'br' }).response, 100);
    expect(read?.size ?? null).toBe(size);
  });

  it('is watched while the driver unpacks it only where the browser told its size', async () => {
    const { bodies, answer, told, guarded } = tab(entries);
    told.set(API, [[900, 1000]]);
    await bodies.read(answer({ packed: 900, coding: 'br' }).response, 100);
    expect(guarded).toEqual([1000]);
    await bodies.read(answer({ packed: 900 }).response, 100);
    await bodies.read(answer({ packed: 2, coding: 'gzip' }).response, 100);
    expect(guarded).toEqual([1000]);
  });

  it('has a size nobody believes on the site that cost a browser, by whatever address it came there', async () => {
    const { bodies, answer, told, during, doubted, guarded } = tab(entries);
    told.set(API, [[900, 1000]]);
    const made = { packed: 900, coding: 'br' };
    bodies.visits(['https://start.example/a', 'about:blank']);
    during.ends = true;
    await bodies.read(answer(made).response, 100);
    expect(guarded).toEqual([1000]);
    for (const host of ['start.example', 'www.example.org']) {
      expect(doubted.hasOneOf([host])).toBe(true);
    }
    expect(doubted.hasOneOf(['', 'api.example.net'])).toBe(false);
    // Left out, or read from the cache; one that can be no larger than the limit is as before.
    expect(await bodies.read(answer({ ...made, cache: 'no-store' }).response, 100)).toBeNull();
    await keep(entries, answerKeys(API, SHOWN)[0] ?? '', packed, 'later');
    const kept = answer({ packed: packed.length, coding: 'gzip', date: 'later' });
    expect(await bodies.read(kept.response, 100)).toMatchObject({ size: 101 });
    expect(await bodies.read(answer({ packed: 7, coding: 'gzip' }).response, 100)).not.toBeNull();
    expect(guarded).toEqual([1000]);
  });

  it('is not watched while the browser draws its page, and a picture waits for those under way', async () => {
    const { bodies, answer, told, during, guarded } = tab(entries);
    told.set(API, [[900, 1000]]);
    const read = () => bodies.read(answer({ packed: 900, coding: 'br' }).response, 100);
    let drawn: () => void = () => undefined;
    const picture = bodies.apart(() => new Promise<void>((resolve) => (drawn = resolve)));
    const first = read();
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(guarded).toEqual([]);
    drawn();
    await picture;
    expect(await first).toMatchObject({ size: 5 });
    expect(guarded).toEqual([1000]);
    // Nor is one read that waited while the site cost another browser its end.
    const second = bodies.apart(() => new Promise<void>((resolve) => (drawn = resolve)));
    const waiting = read();
    await new Promise((resolve) => setTimeout(resolve, 200));
    during.doubt();
    drawn();
    await second;
    expect(await waiting).toBeNull();
    expect(guarded).toEqual([1000]);
    // One that began beside a body that takes long is not begun beside another.
    let over: () => void = () => undefined;
    const long = bodies.apart(() => new Promise<void>((resolve) => (over = resolve)));
    let began = false;
    const late = bodies.apart(() => {
      began = true;
      return new Promise<void>((resolve) => (drawn = resolve));
    });

    expect(began).toBe(false);
    await vi.waitFor(
      () => {
        expect(began).toBe(true);
      },
      { timeout: 4000 },
    );
    let idle = false;
    const next = bodies.apart(() => {
      idle = true;
      return Promise.resolve();
    });
    over();
    await long;
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(idle).toBe(false);
    drawn();
    await Promise.all([late, next]);

    // A picture that fails gives its place back.
    await expect(bodies.apart(() => Promise.reject(new Error('gone')))).rejects.toThrow('gone');
    expect(await bodies.apart(() => Promise.resolve(1))).toBe(1);
  });

  it('waits for a picture of its page without the room other browsers wait for', async () => {
    const turns = new Turns(LIMITS.together, 60_000);
    const [one, other] = [tab(entries, LIMITS, turns), tab(entries, LIMITS, turns)];
    let drawn: () => void = () => undefined;
    const picture = one.bodies.apart(() => new Promise<void>((resolve) => (drawn = resolve)));
    const ask = ({ told, bodies, answer }: ReturnType<typeof tab>) => {
      told.set(API, [[900, LIMITS.uncached]]);
      const { response } = answer({ packed: 900, coding: 'br', cache: 'no-store' });
      return bodies.read(response, 100);
    };
    const waiting = ask(one);
    await new Promise((resolve) => setTimeout(resolve, 200));
    expect(await ask(other)).toMatchObject({ size: 5 });
    expect(one.guarded).toEqual([]);
    drawn();
    await picture;
    expect(await waiting).toMatchObject({ size: 5 });
  });

  it('is known where the driver tells of an answer before it tells of its page', async () => {
    const { bodies, answer, told, page, frame } = tab(entries);
    page.emit('response', answer({ packed: 10, navigation: true }).response);
    const early = answer({ packed: 900, coding: 'br' });
    page.emit('request', early.request);
    page.emit('requestfinished', early.request);
    const reading = bodies.read(early.response, 100);
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    told.set(API, [[900, 1000]]);
    expect(await reading).toMatchObject({ size: 5 });
  });

  it('is unknown in the first page of a frame whose empty document asked for something', async () => {
    const { bodies, answer, told, page, frame } = tab(entries);
    page.emit('request', answer({ packed: 900 }).request);
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    told.set(API, [[900, 1000]]);
    const read = () => bodies.read(answer({ packed: 900, coding: 'br' }).response, 100);
    expect(await read()).toBeNull();
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    expect(await read()).toMatchObject({ size: 5 });
  });

  it('belongs to the document that asked for it, not to the next one in its frame', async () => {
    const { bodies, answer, told, frame, page } = tab(entries);
    const { response, body } = answer({ packed: 900, coding: 'br', cache: 'no-store' });
    const reading = bodies.read(response, 100);
    await new Promise((resolve) => setTimeout(resolve, 50));
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    page.emit('requestfinished', answer({ packed: 900 }).request);
    told.set(API, [[900, 1000]]);
    expect(await reading).toBeNull();
    expect(body).not.toHaveBeenCalled();
  });

  it('is found under the address first asked for, before its redirects', async () => {
    const { bodies, answer, told, page } = tab(entries);
    const first = answer({ url: `${API}?old`, packed: 0, status: 307 }).request;
    const { response, request } = answer({ packed: 900, coding: 'br', from: first });
    page.emit('requestfinished', first);
    page.emit('request', request);
    told.set(`${API}?old`, [[900, 1000]]);
    expect(await bodies.read(response, 100)).toMatchObject({ size: 5 });
  });

  it('of several codings, or of a length nobody knows, is never asked for', async () => {
    const { bodies, answer, told } = tab(entries);
    told.set(API, [[900, 2]]);
    for (const made of [
      { packed: 900, coding: 'gzip, gzip' },
      { packed: 7, coding: 'gzip, br' },
      { packed: 0, coding: 'gzip' },
      { packed: 7, coding: 'gzip', worker: true },
    ]) {
      const { response, body } = answer({ cache: 'no-store', ...made });
      expect(await bodies.read(response, 100)).toBeNull();
      expect(body).not.toHaveBeenCalled();
    }
  });

  it('waits for no other browser’s, nor for one of its own that is not there', async () => {
    const turns = new Turns(LIMITS.together, 60_000);
    const [one, other] = [tab(entries, LIMITS, turns), tab(entries, LIMITS, turns)];
    // A page that asks for many the cache never holds, each as large as may be.
    const { promise: held, resolve: ends } = Promise.withResolvers<Buffer<ArrayBuffer>>();
    const many = Array.from({ length: 20 }, (_, at) => {
      const url = `${API}?${String(at)}`;
      one.told.set(url, [[900, 16_000]]);
      const made = one.answer({ url, packed: 900, coding: 'br', cache: 'no-store' });
      made.body.mockReturnValue(held);
      return made;
    });
    const all = many.map(({ response }) => one.bodies.read(response, 100));
    await vi.waitFor(() => {
      expect(many.filter(({ body }) => body.mock.calls.length > 0)).toHaveLength(1);
    });
    const small = other.answer({ packed: 7, coding: 'gzip' });
    const reading = other.bodies.read(small.response, 100);
    ends(Buffer.alloc(5));
    expect(await reading).toMatchObject({ size: 5 });
    expect(many.filter(({ body }) => body.mock.calls.length > 0).length).toBeLessThan(4);
    one.bodies.close();
    await Promise.all(all);
  });

  it('is waited for no longer once its tab is closed', async () => {
    const { bodies, answer, page, warn } = tab(entries);
    const reading = bodies.read(answer({ packed: 900, coding: 'br' }).response, 100);
    page.emit('close');
    const started = Date.now();
    expect(await reading).toBeNull();
    expect(Date.now() - started).toBeLessThan(200);
    expect(warn).not.toHaveBeenCalled();
  });

  it('is counted anew with a new document, not with an address a page writes', async () => {
    const { bodies, answer, told, page, frame } = tab(entries);
    const ends = () => {
      page.emit('requestfinished', answer({ packed: 900 }).request);
    };
    const read = () => bodies.read(answer({ packed: 900, coding: 'br' }).response, 100);
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    ends();
    ends();
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    told.set(API, [[900, 1000]]);
    expect(await read()).toMatchObject({ size: 5 });
    // One written by a script, and a load that failed, change nothing.
    frame._eventEmitter.emit('navigated', {});
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} }, error: 'aborted' });
    expect(await read()).toBeNull();
    // A document the browser brought back has answers nobody counted.
    frame._eventEmitter.emit('navigated', { newDocument: {} });
    told.set(API, [
      [900, 1000],
      [900, 1000],
    ]);
    expect(await read()).toBeNull();
  });

  it('has the browser list sizes from a document’s first request on, once for each, and only where bodies are wanted', () => {
    const { bodies, answer, page, frame, evaluated } = tab(entries);
    const asks = (made: Partial<Answer> = {}) => {
      page.emit('request', answer({ packed: 900, ...made }).request);
    };
    asks();
    bodies.want(true);
    asks({ navigation: true });
    expect(evaluated).toEqual([]);
    asks();
    asks();
    expect(evaluated).toEqual([expect.stringContaining('PerformanceObserver')]);
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    asks();
    expect(evaluated).toHaveLength(2);
    frame._eventEmitter.emit('navigated', { newDocument: { request: {} } });
    bodies.want(false);
    asks();
    expect(evaluated).toHaveLength(2);
  });

  it('is read of no browser whose driver has not what this needs', () => {
    const { bodies } = tab(entries);
    const other = Object.assign(new EventEmitter(), { mainFrame: () => ({}) });
    expect(() => {
      bodies.hear(other as unknown as Page);
    }).toThrow('the driver is not the one Kage knows');
  });

  it('is left out in time where the page does not answer', async () => {
    const { bodies, answer, state } = tab(entries);
    state.answers = false;
    const { response, body } = answer({ packed: 900, coding: 'br', cache: 'no-store' });
    const started = Date.now();
    expect(await bodies.read(response, 100)).toBeNull();
    expect(Date.now() - started).toBeLessThan(2000);
    expect(body).not.toHaveBeenCalled();
  });

  it('is waited for no longer once nobody wants it or the browser is closed, and keeps no turn', async () => {
    const turns = new Turns(LIMITS.together, 60_000);
    const { bodies, answer, told } = tab(entries, LIMITS, turns);
    told.set(API, [[900, 1000]]);
    const held = await turns.take(LIMITS.together, new AbortController().signal);
    const caller = new AbortController();
    const small = { packed: 7, coding: 'gzip' };
    const [first, second] = [answer(small), answer(small)];
    const gone = bodies.read(first.response, 100, caller.signal);
    const closed = bodies.read(second.response, 100);
    await new Promise((resolve) => setTimeout(resolve, 20));
    caller.abort();
    expect(await gone).toBeNull();
    bodies.close();
    expect(await closed).toBeNull();
    held?.();
    expect(first.body).not.toHaveBeenCalled();
    expect(second.body).not.toHaveBeenCalled();
    const next = await turns.take(LIMITS.together, AbortSignal.timeout(1000));
    expect(next).not.toBeNull();
    next?.();
  });

  it('has the driver told of a page that came short that it failed (F516)', () => {
    const { bodies } = tab(entries, LIMITS, new Turns(LIMITS.together, 60_000));
    const requestId = 'short';
    bodies.heard({
      method: 'Network.requestWillBeSent',
      params: { requestId, url: API, method: 'GET', cause: 'TYPE_DOCUMENT' },
    });
    bodies.heard({
      method: 'Network.responseReceived',
      params: { requestId, status: 200, headers: [{ name: 'content-length', value: '9' }] },
    });
    const end = {
      method: 'Network.requestFinished',
      params: { requestId, transferSize: 90, encodedBodySize: 8 },
    };
    bodies.heard(end);
    expect(end.method).toBe('Network.requestFailed');
  });

  it('gives its turn back where the driver has none, and fails as the driver does', async () => {
    const turns = new Turns(LIMITS.together, 60_000);
    const { bodies, answer } = tab(entries, LIMITS, turns);
    const { response, body } = answer({ packed: 100, status: 304 });
    body.mockRejectedValue(new Error('no body for redirects'));
    await expect(bodies.read(response, 100)).rejects.toThrow('no body for redirects');
    expect(await turns.take(LIMITS.together, AbortSignal.timeout(1000))).not.toBeNull();
  });
});
