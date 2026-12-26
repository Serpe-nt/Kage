import type { DriverMessage } from '@kage/engine-core';
import { describe, expect, it } from 'vitest';

import { CutHeads } from './cut-heads.js';

const HEAD = 'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n';

interface Case {
  readonly type?: string;
  readonly headersText?: string | undefined;
  readonly statusCode?: number;
  readonly response?: Readonly<Record<string, unknown>>;
  readonly dataLength?: number;
  readonly came?: number;
}

/** What the driver is told at the end of an answer whose head came short of its empty line. */
function endOf(made: Case, heads = new CutHeads(), sessionId = 'tab'): DriverMessage {
  const tell = (method: string, params: Record<string, unknown>): DriverMessage => {
    const message = { method, sessionId, params: { requestId: '7', ...params } };
    heads.heard(message);
    return message;
  };
  tell('Network.requestWillBeSent', { type: made.type ?? 'Document' });
  tell('Network.responseReceivedExtraInfo', {
    statusCode: made.statusCode ?? 200,
    headersText: 'headersText' in made ? made.headersText : HEAD,
  });
  tell('Network.responseReceived', { response: { status: 200, ...made.response } });
  if (made.dataLength !== undefined) {
    tell('Network.dataReceived', { dataLength: made.dataLength });
  }
  return tell('Network.loadingFinished', {
    timestamp: 12.5,
    encodedDataLength: made.came ?? HEAD.length - 2,
  });
}

const FAILED = {
  method: 'Network.loadingFailed',
  sessionId: 'tab',
  params: {
    requestId: '7',
    timestamp: 12.5,
    type: 'Document',
    errorText: 'net::ERR_RESPONSE_HEADERS_TRUNCATED',
    canceled: false,
  },
};

describe('a page whose answer ended inside its head (F516)', () => {
  it('is told as failed', () => {
    expect(endOf({})).toEqual(FAILED);
    expect(endOf({ dataLength: 0 })).toEqual(FAILED);
  });

  it('is told as failed to every session of the debugger', () => {
    const heads = new CutHeads();
    const tell = (sessionId: string, method: string, params: Record<string, unknown>) => {
      const message = { method, sessionId, params: { requestId: '7', ...params } };
      heads.heard(message);
      return message;
    };
    for (const [method, params] of [
      ['Network.requestWillBeSent', { type: 'Document' }],
      ['Network.responseReceivedExtraInfo', { statusCode: 200, headersText: HEAD }],
      ['Network.responseReceived', { response: { status: 200 } }],
      ['Network.loadingFinished', { encodedDataLength: HEAD.length - 4 }],
    ] as const) {
      const told = ['one', 'other'].map((sessionId) => tell(sessionId, method, params).method);
      if (method === 'Network.loadingFinished') {
        expect(told).toEqual(['Network.loadingFailed', 'Network.loadingFailed']);
      }
    }
  });

  it.each<[string, Case]>([
    ['an empty page', { came: HEAD.length }],
    ['one after a proxy asked for credentials, which counts too', { came: HEAD.length + 200 }],
    ['one whose lines end with a bare line feed (F612)', { came: HEAD.length - 3 }],
    [
      'one of more lines that end so (F612)',
      { headersText: HEAD.replace('\r\n\r\n', '\r\nA: b\r\nC: d\r\n\r\n'), came: HEAD.length + 7 },
    ],
    ['one with a body, however its lines end', { dataLength: 1 }],
    ['one of HTTP/2, of which there is no text', { headersText: undefined }],
    ['a kept page the site said is current', { statusCode: 304 }],
    ['one from the cache', { response: { fromDiskCache: true } }],
    ['one of a service worker', { response: { fromServiceWorker: true } }],
    ['one of which nothing came over the network', { came: 0 }],
    ['a script', { type: 'Script' }],
  ])('leaves alone what is none: %s', (_what, made) => {
    expect(endOf(made).method).toBe('Network.loadingFinished');
  });

  it('leaves a failure and what it knows nothing of as they are', () => {
    const heads = new CutHeads();
    for (const message of [
      { method: 'Page.frameNavigated', params: {} },
      {
        method: 'Network.loadingFailed',
        params: { requestId: '1', errorText: 'net::ERR_ABORTED' },
      },
      { method: 'Network.loadingFinished', params: { requestId: '2', encodedDataLength: 1 } },
    ]) {
      const before = structuredClone(message);
      heads.heard(message);
      expect(message).toEqual(before);
    }
  });

  it('forgets the oldest of many that never end', () => {
    const heads = new CutHeads();
    for (let nth = 0; nth < 300; nth += 1) {
      heads.heard({
        method: 'Network.requestWillBeSent',
        params: { requestId: `more-${String(nth)}`, type: 'Document' },
      });
    }
    heads.heard({
      method: 'Network.responseReceivedExtraInfo',
      params: { requestId: 'more-0', statusCode: 200, headersText: HEAD },
    });
    heads.heard({
      method: 'Network.responseReceived',
      params: { requestId: 'more-0', response: { status: 200 } },
    });
    const end = {
      method: 'Network.loadingFinished',
      params: { requestId: 'more-0', encodedDataLength: 1 },
    };
    heads.heard(end);
    expect(end.method).toBe('Network.loadingFinished');
    expect(endOf({}, heads)).toEqual(FAILED);
  });
});
