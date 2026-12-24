import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';

import { describe, expect, it, vi } from 'vitest';

import { boundMessages, countMessages, MESSAGE_LIMITS, type MessageLimits } from './driver-pipe.js';
import { silentLog } from './engine.js';
import { MessageRoom } from './message-room.js';

/** Limits of ten bytes. */
const TEN = { event: 10, answer: 10 };

/** What `countMessages` reports of chunks that come one after the other. */
async function reportedOf(limits: MessageLimits, ...chunks: string[]): Promise<number[]> {
  const pipe = new PassThrough();
  const over: number[] = [];
  const read: string[] = [];
  pipe.on('data', (chunk: Buffer) => read.push(chunk.toString()));
  countMessages(pipe, limits, (bytes) => over.push(bytes));
  for (const chunk of chunks) {
    pipe.write(chunk);
    await new Promise(setImmediate);
  }
  // Whoever listened before still gets every byte.
  expect(read.join('')).toBe(chunks.join(''));
  return over;
}

const reported = (...chunks: string[]) => reportedOf(TEN, ...chunks);

describe('the length of a browser’s messages', () => {
  it('is an event’s or an answer’s, by how the message begins, in whatever chunks', async () => {
    const limits = { event: 20, answer: 30 };
    const [event, answer] = ['{"method":"12345678"', '{"id":1,"result":"1234567890"}'];
    expect(await reportedOf(limits, `${event}\0${answer}\0${event}\0`)).toEqual([]);
    expect(await reportedOf(limits, `${answer}\0${event}}\0`)).toEqual([21]);
    expect(await reportedOf(limits, `${event}\0${answer} \0`)).toEqual([31]);
    // Each byte in a chunk of its own.
    expect(await reportedOf(limits, ...Array.from(`${event}\0${event}}`))).toEqual([21]);
    expect(await reportedOf(limits, ...Array.from(`${answer} `))).toEqual([31]);
    // What is not surely an event has the limit of an answer.
    for (const other of ['{"methods":1', '{"id":1,"method":', ' {"method":']) {
      expect(await reportedOf(limits, other.padEnd(30))).toEqual([]);
      expect(await reportedOf(limits, other.padEnd(31))).toEqual([31]);
    }
    expect(await reportedOf({ event: 1, answer: 30 }, '{"method"', '\0')).toEqual([]);
  });

  it('is counted over the chunks a message comes in', async () => {
    expect(await reported('1234', '5678', '90', '\0')).toEqual([]);
    expect(await reported('1234', '5678', '901', '\0')).toEqual([11]);
  });

  it('begins anew after each message, wherever its end is in a chunk', async () => {
    expect(await reported('123456\0' + '123456\0' + '123456', '7890\0')).toEqual([]);
    expect(await reported('1234567890', '\0' + '1234567890\0')).toEqual([]);
    expect(await reported('1234567890\0', '1234567890', '\0\0')).toEqual([]);
    expect(await reported('123456\0' + '12345678901\0' + '1')).toEqual([11]);
    expect(await reported('1234567890\0' + '123456', '78901')).toEqual([11]);
  });

  it('is reported once', async () => {
    expect(await reported('12345678901', '2', '\0' + '12345678901\0')).toEqual([11]);
  });

  it('is known before whoever listened already gets the chunk', async () => {
    const pipe = new PassThrough();
    const order: string[] = [];
    pipe.on('data', () => order.push('read'));
    countMessages(pipe, { event: 1, answer: 1 }, () => order.push('over'));
    pipe.write('12');
    await new Promise(setImmediate);
    expect(order).toEqual(['over', 'read']);
  });

  it('is counted in bytes', async () => {
    expect(await reported('ééééé\0')).toEqual([]);
    expect(await reported('ééééé1\0')).toEqual([11]);
  });

  it('may be what a large picture of a page has, and is shorter than Node’s longest string', () => {
    const picture = Math.ceil((16_384 * (2560 * 3 + 1)) / 3) * 4;
    expect(MESSAGE_LIMITS.answer).toBeGreaterThan(picture);
    expect(MESSAGE_LIMITS.answer).toBeLessThan(0x1fffffe8);
    expect(MESSAGE_LIMITS.event).toBeLessThan(MESSAGE_LIMITS.answer);
  });
});

/** A driver whose pipe, connection and process are named as the pinned ones name them. */
function driver() {
  const pipe = new PassThrough();
  const heard: unknown[] = [];
  const transport = {
    _pipeRead: pipe,
    _pendingBuffers: [] as unknown[],
    onmessage: (message: unknown): void => {
      heard.push(message);
    },
  };
  pipe.on('data', (chunk: Buffer) => transport._pendingBuffers.push(chunk));
  let ends = (): void => undefined;
  const ended = new Promise<void>((resolve) => (ends = resolve));
  const kill = vi.fn(() => ended);
  const close = vi.fn(() => ended);
  const process = new EventEmitter();
  const browserProcess = { kill, close, process };
  const side = {
    _browser: { _connection: { _transport: transport }, options: { browserProcess } },
  };
  const context = { _connection: { toImpl: () => side } };
  return { context, side, pipe, transport, heard, kill, close, process, ends };
}

describe('a browser with bounded messages', () => {
  it('is ended by one that is too long, with one warning and no other browser', async () => {
    const [long, other] = [driver(), driver()];
    const warn = vi.fn();
    const [gone, otherGone] = [long, other].map(({ context }) =>
      boundMessages(context, 'p1', { ...silentLog, warn }, TEN),
    );
    other.pipe.write('1234567890\0');
    long.pipe.write('1234567890');
    await new Promise(setImmediate);
    expect(long.kill).not.toHaveBeenCalled();
    long.pipe.write('secret');
    // Nothing of the message is kept, nor told.
    await vi.waitFor(() => {
      expect(long.transport._pendingBuffers).toEqual([]);
    });
    expect(long.pipe.destroyed).toBe(true);
    expect(long.kill).toHaveBeenCalledOnce();
    // Its profile is free once its process is gone.
    let free = false;
    const waited = gone?.().then(() => (free = true));
    await new Promise(setImmediate);
    expect(free).toBe(false);
    long.ends();
    await waited;
    expect(free).toBe(true);
    await otherGone?.();
    expect(warn.mock.calls).toEqual([
      [{ persona_id: 'p1', bytes: 16 }, expect.not.stringContaining('secret')],
    ]);
    expect(other.kill).not.toHaveBeenCalled();
    expect(other.pipe.destroyed).toBe(false);
  });

  it('hands the driver a request without what was sent with it, and all else as it is', () => {
    const { context, transport, heard } = driver();
    boundMessages(context, 'p1', silentLog);
    const request = { url: 'https://a.test/', method: 'POST', hasPostData: true };
    const sent = { postData: 'a', postDataEntries: [{ bytes: 'YQ==' }] };
    transport.onmessage({
      method: 'Network.requestWillBeSent',
      params: { requestId: '1', request: { ...request, ...sent } },
    });
    transport.onmessage({
      method: 'Fetch.requestPaused',
      params: { requestId: '2', request: { ...request, ...sent } },
    });
    // Firefox names the request itself in the event.
    transport.onmessage({
      method: 'Network.requestWillBeSent',
      params: { requestId: '3', ...request, postData: 'YQ==' },
    });
    const others = [
      { method: 'Network.requestWillBeSent' },
      { method: 'Network.requestWillBeSent', params: { requestId: '4', request } },
      { method: 'Runtime.bindingCalled', params: { postData: 'its own' } },
      { id: 5, result: { postData: 'its own' } },
    ];
    others.forEach((message) => {
      transport.onmessage(message);
    });
    expect(heard).toEqual([
      { method: 'Network.requestWillBeSent', params: { requestId: '1', request } },
      { method: 'Fetch.requestPaused', params: { requestId: '2', request } },
      { method: 'Network.requestWillBeSent', params: { requestId: '3', ...request } },
      ...others,
    ]);
  });

  it.each<{
    how: string;
    ends: (one: ReturnType<typeof driver>) => unknown;
    /** Whether it can end so while it waits: what waits sends nothing. */
    waiting?: false;
  }>([
    { how: 'its process ends', ends: ({ process }) => process.emit('exit') },
    { how: 'its pipe is closed', ends: ({ pipe }) => pipe.destroy() },
    {
      how: 'it is closed',
      ends: ({ side, close }) => {
        void side._browser.options.browserProcess.close();
        expect(close).toHaveBeenCalledOnce();
      },
    },
    {
      how: 'its message is too long',
      ends: ({ pipe }) => pipe.write('x'.repeat(60)),
      waiting: false,
    },
  ])('waits for no other, and none for it, once $how', async ({ ends, waiting }) => {
    const limits = { event: 100, answer: 100 };
    const quiet = { together: 50, small: 10, silentMs: 60_000 };
    // Once as the one that is read on, once as one that waits.
    for (const which of waiting === false ? [0] : [0, 1]) {
      const room = new MessageRoom(quiet);
      const both = [driver(), driver()] as const;
      for (const { context } of both) {
        boundMessages(context, 'p1', silentLog, limits, undefined, room);
      }
      both[0].pipe.write('x'.repeat(45));
      await new Promise(setImmediate);
      both[1].pipe.write('x'.repeat(40));
      await vi.waitFor(() => {
        expect(both.map(({ pipe }) => pipe.isPaused())).toEqual([false, true]);
      });
      const [one, other] = which === 0 ? both : [both[1], both[0]];
      ends(one);
      await vi.waitFor(() => {
        expect([one.pipe.isPaused(), other.pipe.isPaused()]).toEqual([false, false]);
      });
    }
  });

  it('is not used where it ended already', () => {
    const { context, pipe } = driver();
    pipe.destroy();
    expect(() => boundMessages(context, 'p1', silentLog)).toThrow('ended as it started');
    // The driver told of it already, and knows the context no more.
    context._connection.toImpl = () => {
      throw new TypeError('no such object');
    };
    expect(() => boundMessages(context, 'p1', silentLog)).toThrow('ended as it started');
  });

  it('is not used where the driver has not the names it is reached by', () => {
    const refused = (change: (parts: ReturnType<typeof driver>) => void) => {
      const parts = driver();
      change(parts);
      expect(() => boundMessages(parts.context, 'p1', silentLog)).toThrow(
        'the driver is not the one Kage knows',
      );
    };
    refused(({ context }) => Reflect.deleteProperty(context, '_connection'));
    refused(({ side }) => Reflect.deleteProperty(side, '_browser'));
    refused(({ side }) => Reflect.deleteProperty(side._browser, '_connection'));
    refused(({ side }) => Reflect.deleteProperty(side._browser._connection, '_transport'));
    for (const name of ['kill', 'close', 'process']) {
      refused(({ side }) => Reflect.deleteProperty(side._browser.options.browserProcess, name));
    }
    for (const name of ['_pipeRead', '_pendingBuffers', 'onmessage']) {
      refused(({ transport }) => Reflect.deleteProperty(transport, name));
    }
  });
});
