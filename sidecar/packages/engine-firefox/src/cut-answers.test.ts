import type { DriverMessage } from '@kage/engine-core';
import { describe, expect, it } from 'vitest';

import { CutAnswers } from './cut-answers.js';

interface Case {
  readonly url?: string;
  readonly cause?: string;
  readonly status?: number;
  readonly statusText?: string;
  readonly headers?: Readonly<Record<string, string>>;
  readonly fromCache?: boolean;
  readonly fromServiceWorker?: boolean;
  readonly transferSize?: number;
  readonly encodedBodySize?: number;
  readonly protocolVersion?: string;
}

const EMPTY = { encodedBodySize: 0 } as const;

/** What the driver is told at the end of an answer of which 1000 bytes came. */
function endOf(made: Case, answers = new CutAnswers(), requestId = '7'): DriverMessage {
  answers.heard({
    method: 'Network.requestWillBeSent',
    params: {
      requestId,
      url: made.url ?? 'https://site.test/',
      cause: made.cause ?? 'TYPE_DOCUMENT',
    },
  });
  answers.heard({
    method: 'Network.responseReceived',
    params: {
      requestId,
      status: made.status ?? 200,
      statusText: made.statusText ?? 'OK',
      fromCache: made.fromCache ?? false,
      fromServiceWorker: made.fromServiceWorker ?? false,
      headers: Object.entries(made.headers ?? { 'Content-Length': '2000' }).map((line) => ({
        name: line[0],
        value: line[1],
      })),
    },
  });
  const end: DriverMessage = {
    method: 'Network.requestFinished',
    sessionId: 'tab',
    params: {
      requestId,
      transferSize: made.transferSize ?? 1200,
      encodedBodySize: made.encodedBodySize ?? 1000,
      protocolVersion: made.protocolVersion ?? 'http/1.1',
    },
  };
  answers.heard(end);
  return end;
}

const FAILED = {
  method: 'Network.requestFailed',
  sessionId: 'tab',
  params: { requestId: '7', errorCode: 'NS_ERROR_NET_PARTIAL_TRANSFER' },
};

describe('a page whose answer ended before it was whole (F516)', () => {
  it.each<[string, Case]>([
    ['short of its length', {}],
    ['right after its head', { transferSize: 200, encodedBodySize: 0 }],
    ['an error page', { status: 503 }],
    ['an error page right after its head', { status: 404, transferSize: 200, encodedBodySize: 0 }],
    ['packed, as sent', { headers: { 'content-length': '1001', 'content-encoding': 'br' } }],
    // As measured on Camoufox 156, straight and through a tunnel.
    ...[0, 39].flatMap((opened): [string, Case][] => [
      [
        `with a status line that broke off, after ${opened} bytes`,
        { statusText: 'O', headers: {}, encodedBodySize: 0, transferSize: 14 + opened },
      ],
      [
        `with a head that broke off in a value after two cookies, after ${opened} bytes`,
        { headers: { 'Set-Cookie': 'a=1\nb=2', Vary: 'Acc' }, ...EMPTY, transferSize: 60 + opened },
      ],
      [
        `with a head that broke off in a value, after ${opened} bytes`,
        {
          headers: { 'Content-Type': 'text/html; char' },
          encodedBodySize: 0,
          transferSize: 46 + opened,
        },
      ],
      [
        `with a head that broke off after a line, after ${opened} bytes`,
        { headers: { 'Content-Type': 'text/html' }, encodedBodySize: 0, transferSize: 42 + opened },
      ],
    ]),
    [
      'over plain http, with a head that broke off after a line',
      {
        url: 'http://site.test/',
        headers: { 'Content-Type': 'text/html' },
        ...EMPTY,
        transferSize: 42,
      },
    ],
  ])('is told as failed: %s', (_what, made) => {
    expect(endOf(made)).toEqual(FAILED);
  });

  it.each<[string, Case]>([
    ['a whole one', { encodedBodySize: 2000 }],
    ['one longer than it said', { encodedBodySize: 2001 }],
    ['one without a length', { headers: {} }],
    ...[78, 117].map((transferSize): [string, Case] => [
      `an empty one with its whole head, ${transferSize} bytes`,
      {
        headers: { 'Content-Type': 'text/html; charset=utf-8', Connection: 'close' },
        encodedBodySize: 0,
        transferSize,
      },
    ]),
    // Whole heads that are not as long as the one Firefox makes of them (F612).
    ...[0, 39].flatMap((opened): [string, Case][] =>
      (
        [
          ['with two cookies', { 'Set-Cookie': 'a=1\nb=2', Connection: 'close' }, 72],
          ['with two lines Firefox joins with a comma', { Vary: 'Accept, Cookie' }, 47],
          ['with a line without the space after its colon', { A: 'b', Connection: 'close' }, 43],
          ['with no such space at all', { A: 'b', Connection: 'close' }, 42],
          ['whose lines end with a bare line feed', { A: 'b', Connection: 'close' }, 40],
          ['with a line that Firefox left out', { 'Content-Type': 'text/html' }, 69],
          // Nobody can tell it from a line left out.
          ['or a head that broke off in a name', { Date: 'Sat, 26 Dec 2026 00:00:00 GMT' }, 64],
          // Nor these from lines written without the space, or ended with a line feed.
          ['or a head of two lines that broke off after them', { A: 'b', C: 'd' }, 29],
          ['or one that broke off in its fourth value', { A: 'b', C: 'd', E: 'f', G: 'h' }, 39],
        ] as const
      ).map(([what, headers, bytes]) => [
        `an empty one ${what}, after ${opened} bytes`,
        { headers, ...EMPTY, transferSize: bytes + opened },
      ]),
    ),
    // As many more as a tunnel's word less a break: over plain `http` there is none.
    ...[73, 75].map((transferSize): [string, Case] => [
      `an empty one over http with lines Firefox left out, ${transferSize} bytes`,
      { url: 'http://site.test/', headers: { Connection: 'close' }, ...EMPTY, transferSize },
    ]),
    ['an empty one of HTTP/2', { headers: {}, encodedBodySize: 0, protocolVersion: 'h2' }],
    ['an empty error answer', { status: 403, headers: {}, encodedBodySize: 0 }],
    ['one whose length is no number', { headers: { 'content-length': '2000, 2000' } }],
    ['one in chunks', { headers: { 'content-length': '2000', 'transfer-encoding': 'chunked' } }],
    ['a redirect', { status: 302 }],
    ['no content', { status: 204 }],
    ['a part', { status: 206 }],
    ['one the browser kept', { status: 304 }],
    ['one from the cache', { fromCache: true }],
    ['one of a service worker', { fromServiceWorker: true }],
    ['one of which nothing came over the network', { transferSize: 0, encodedBodySize: 0 }],
    ['a frame', { cause: 'TYPE_SUBDOCUMENT' }],
    ['a script', { cause: 'TYPE_SCRIPT' }],
  ])('leaves alone what is none: %s', (_what, made) => {
    expect(endOf(made).method).toBe('Network.requestFinished');
  });

  it('leaves a failure and what it knows nothing of as they are', () => {
    const answers = new CutAnswers();
    for (const message of [
      { method: 'Page.ready' },
      { method: 'Network.requestFailed', params: { requestId: '1', errorCode: 'NS_ERROR_ABORT' } },
      { method: 'Network.requestFinished', params: { requestId: '2', encodedBodySize: 1 } },
    ]) {
      const before = structuredClone(message);
      answers.heard(message);
      expect(message).toEqual(before);
    }
  });

  it('forgets the oldest of many that never end', () => {
    const answers = new CutAnswers();
    const ask = (requestId: string) => {
      answers.heard({
        method: 'Network.requestWillBeSent',
        params: { requestId, cause: 'TYPE_DOCUMENT' },
      });
    };
    ask('first');
    for (let nth = 0; nth < 300; nth += 1) {
      ask(`more-${String(nth)}`);
    }
    const late = {
      method: 'Network.responseReceived',
      params: {
        requestId: 'first',
        status: 200,
        headers: [{ name: 'content-length', value: '9' }],
      },
    };
    answers.heard(late);
    const end: DriverMessage = {
      method: 'Network.requestFinished',
      params: { requestId: 'first', transferSize: 1, encodedBodySize: 1 },
    };
    answers.heard(end);
    expect(end.method).toBe('Network.requestFinished');
    expect(endOf({}, answers)).toEqual(FAILED);
  });
});
