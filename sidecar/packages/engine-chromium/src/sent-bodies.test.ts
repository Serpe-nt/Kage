/** Documents as the site sent them, and what stands in where Chrome has none (F565). */
import type { DriverResponse } from '@kage/engine-core';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { MAX_SENT_BODY, SentBodies, markedText, type BrowserSession } from './sent-bodies.js';

const TAB = 'TAB';
/** `Привет` as KOI8-R writes it. */
const SENT = Buffer.from([0xf0, 0xd2, 0xc9, 0xd7, 0xc5, 0xd4]);
const MARKED = Buffer.from('\uFEFFПривет');

interface Command {
  id: number;
  method: string;
  params: { requestId?: string };
}

/** A browser that answers the commands it is given on a tab's session of its own. */
function browser(answer: (command: Command) => object | null) {
  const heard = new Set<(event: { sessionId: string; message: string }) => void>();
  const sent: string[] = [];
  const session = {
    on: (_event: string, listener: never) => heard.add(listener),
    off: (_event: string, listener: never) => heard.delete(listener),
    send: (method: string, params: { sessionId?: string; message?: string }) => {
      sent.push(method);
      if (method === 'Target.attachToTarget') {
        return Promise.resolve({ sessionId: 'S' });
      }
      if (params.message !== undefined) {
        const command = JSON.parse(params.message) as Command;
        sent.push(command.method);
        const given = answer(command);
        if (given !== null) {
          const message = JSON.stringify({ id: command.id, ...given });
          setImmediate(() => {
            for (const listener of heard) {
              // What another session is answered is not this one's.
              listener({ sessionId: 'other', message: JSON.stringify({ id: command.id }) });
              listener({ sessionId: 'S', message });
            }
          });
        }
      }
      return Promise.resolve({});
    },
  };
  return { session: session as unknown as BrowserSession, sent, heard };
}

/** Knows the bodies `known` as sent, by request, and nothing else. */
const keeps = (known: Record<string, Buffer>) =>
  browser(({ method, params }) => {
    if (method !== 'Network.getResponseBody') {
      return { result: {} };
    }
    const body = known[params.requestId ?? ''];
    return body === undefined
      ? { error: { message: 'No resource with given identifier found' } }
      : { result: { body: body.toString('base64'), base64Encoded: true } };
  });

/** A response of the driver's, which gives what Chrome made of it. */
const response = (documentId: string | undefined, text: Buffer, type = 'text/html') => {
  const body = vi.fn(() => Promise.resolve(text));
  return {
    body,
    headers: () => ({ 'content-type': type }),
    _connection: { toImpl: () => ({ request: () => ({ _documentId: documentId }) }) },
  } as unknown as Omit<DriverResponse, 'body'> & { body: typeof body };
};

const load = (bodies: SentBodies, id: string, size: number) => {
  bodies.asked({ requestId: id, loaderId: id, frameId: TAB, type: 'Document' });
  bodies.received({ requestId: id, dataLength: size });
  bodies.finished({ requestId: id });
};

describe('SentBodies', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('gives a document as it was sent, and asks the driver for none of it', async () => {
    const { session, sent } = keeps({ A: SENT });
    const bodies = new SentBodies(session, TAB);
    await bodies.want(true);
    load(bodies, 'A', SENT.byteLength);
    const shown = response('A', Buffer.from('Привет'));
    expect(await bodies.read(shown)).toEqual({ body: SENT, size: 6 });
    expect(shown.body).not.toHaveBeenCalled();
    expect(sent.indexOf('Network.configureDurableMessages')).toBeLessThan(
      sent.indexOf('Network.getResponseBody'),
    );
  });

  it('waits for the end of a document, whatever hops led to it', async () => {
    const { session } = keeps({ A: SENT });
    const bodies = new SentBodies(session, TAB);
    await bodies.want(true);
    const asked = { requestId: 'A', loaderId: 'A', frameId: TAB, type: 'Document' };
    bodies.asked(asked);
    bodies.received({ requestId: 'A', dataLength: MAX_SENT_BODY });
    const read = bodies.read(response('A', Buffer.from('Привет')));
    bodies.asked(asked);
    bodies.received({ requestId: 'A', dataLength: 6 });
    bodies.finished({ requestId: 'A' });
    expect((await read)?.body).toEqual(SENT);
  });

  it('marks Chrome’s text as UTF-8 where Chrome has not the bytes', async () => {
    const { session, sent } = keeps({ large: SENT });
    const bodies = new SentBodies(session, TAB);
    const text = () => Buffer.from('Привет');
    // Not wanted, so not known.
    load(bodies, 'large', 6);
    expect((await bodies.read(response('large', text())))?.body).toEqual(MARKED);
    await bodies.want(true);
    load(bodies, 'unknown', 6);
    expect((await bodies.read(response('unknown', text())))?.body).toEqual(MARKED);
    // How large it is unpacked is known: it is not asked for.
    const before = sent.length;
    load(bodies, 'large', MAX_SENT_BODY + 1);
    expect((await bodies.read(response('large', text())))?.body).toEqual(MARKED);
    expect(sent).toHaveLength(before);
    bodies.asked({ requestId: 'gone', loaderId: 'gone', frameId: TAB, type: 'Document' });
    bodies.failed({ requestId: 'gone' });
    expect((await bodies.read(response('gone', text())))?.body).toEqual(MARKED);
  });

  describe('of a PDF, which Chrome’s viewer shows (F609)', () => {
    const PDF = Buffer.from('%PDF-1.7 \u00ff', 'latin1');
    const VIEWER = Buffer.from('<!doctype html><embed type="application/pdf">');
    /** One Chrome has once it was asked `looks` times. */
    const viewed = async (looks: number, headers: Record<string, string> = {}) => {
      let asked = 0;
      const { session } = browser(({ method }) => {
        if (method !== 'Network.getResponseBody') {
          return { result: {} };
        }
        asked += 1;
        return asked < looks
          ? { error: { message: 'No resource with given identifier found' } }
          : { result: { body: PDF.toString('base64'), base64Encoded: true } };
      });
      const bodies = new SentBodies(session, TAB);
      await bodies.want(true);
      bodies.asked({ requestId: 'A', loaderId: 'A', frameId: TAB, type: 'Document' });
      bodies.answered({ requestId: 'A', response: { mimeType: 'application/pdf', headers } });
      // What the tab hears is of the viewer's page.
      bodies.received({ requestId: 'A', dataLength: VIEWER.byteLength });
      bodies.finished({ requestId: 'A' });
      return { bodies, shown: response('A', VIEWER, 'application/pdf'), asked: () => asked };
    };

    it('waits for the file, and gives it', async () => {
      const { bodies, shown } = await viewed(4);
      expect(await bodies.read(shown)).toEqual({ body: PDF, size: PDF.byteLength });
      expect(shown.body).not.toHaveBeenCalled();
    });

    it.each([
      ['came packed', { 'Content-Encoding': 'gzip' }],
      ['is longer than Chrome keeps', { 'Content-Length': '16000001' }],
    ])('asks for none that %s', async (_what, headers) => {
      const { bodies, shown, asked } = await viewed(1, headers);
      expect(await bodies.read(shown)).toBeNull();
      expect(asked()).toBe(0);
      expect(shown.body).not.toHaveBeenCalled();
    });

    it('waits no longer than anybody wants it, nor long for one that may come in parts', async () => {
      const never = Number.POSITIVE_INFINITY;
      const left = new AbortController();
      const first = await viewed(never);
      const read = first.bodies.read(first.shown, left.signal);
      left.abort();
      expect(await read).toBeNull();
      const second = await viewed(never);
      const ended = second.bodies.read(second.shown);
      await second.bodies.want(false);
      expect(await ended).toBeNull();
      const third = await viewed(never, { 'Accept-Ranges': 'bytes' });
      const now = vi.spyOn(Date, 'now');
      const parts = third.bodies.read(third.shown);
      now.mockReturnValue(Date.now() + 60_000);
      expect(await parts).toBeNull();
      now.mockRestore();
    });

    it('gives nothing of the viewer’s page where it does not know the document', async () => {
      const { session } = keeps({});
      const shown = response('A', VIEWER, 'application/pdf; x=1');
      expect(await new SentBodies(session, TAB).read(shown)).toBeNull();
      expect(shown.body).not.toHaveBeenCalled();
    });
  });

  it('leaves the answer to a script as the driver gives it', async () => {
    const { session } = keeps({ A: SENT });
    const bodies = new SentBodies(session, TAB);
    await bodies.want(true);
    const text = Buffer.from('{"a":"ä"}');
    expect(await bodies.read(response(undefined, text))).toEqual({ body: text, size: 10 });
  });

  it('knows no document of a frame, and of many the latest two', async () => {
    const { session } = keeps({ A: SENT, B: SENT, C: SENT, F: SENT });
    const bodies = new SentBodies(session, TAB);
    await bodies.want(true);
    for (const id of ['A', 'B', 'C']) {
      load(bodies, id, 6);
    }
    bodies.asked({ requestId: 'F', loaderId: 'F', frameId: 'FRAME', type: 'Document' });
    bodies.finished({ requestId: 'F' });
    const read = async (id: string) =>
      (await bodies.read(response(id, Buffer.from('Привет'))))?.body.byteLength;
    expect(await Promise.all(['A', 'B', 'C', 'F'].map(read))).toEqual([15, 6, 6, 15]);
  });

  it('ends its session, and every wait, once nobody wants the bytes', async () => {
    const { session, sent, heard } = keeps({ A: SENT });
    const bodies = new SentBodies(session, TAB);
    await bodies.want(true);
    bodies.asked({ requestId: 'A', loaderId: 'A', frameId: TAB, type: 'Document' });
    const read = bodies.read(response('A', Buffer.from('Привет')));
    await bodies.want(false);
    expect((await read)?.body).toEqual(MARKED);
    await vi.waitFor(() => {
      expect(sent.at(-1)).toBe('Target.detachFromTarget');
    });
    expect(heard.size).toBe(0);
  });

  it('does without where Chrome refuses or does not answer, and tries again', async () => {
    let refuses = true;
    const { session } = browser(({ method }) =>
      method === 'Network.configureDurableMessages'
        ? refuses
          ? { error: { message: 'no' } }
          : { result: {} }
        : null,
    );
    const bodies = new SentBodies(session, TAB, 50);
    await bodies.want(true);
    load(bodies, 'A', 6);
    expect((await bodies.read(response('A', Buffer.from('Привет'))))?.body).toEqual(MARKED);
    refuses = false;
    await bodies.want(true);
    load(bodies, 'B', 6);
    expect((await bodies.read(response('B', Buffer.from('Привет'))))?.body).toEqual(MARKED);
  });
});

describe('a tab Chrome does not attach to in time', () => {
  it('holds no request up, and is let go of where it comes after all', async () => {
    const { session, sent } = keeps({});
    let attach: (session: { sessionId: string }) => void = () => undefined;
    const slow = {
      ...session,
      send: (method: string, params: never) =>
        method === 'Target.attachToTarget'
          ? new Promise((resolve) => (attach = resolve))
          : session.send(method as never, params),
    } as unknown as BrowserSession;
    const bodies = new SentBodies(slow, TAB, 50);
    await bodies.want(true);
    load(bodies, 'A', 6);
    expect((await bodies.read(response('A', Buffer.from('Привет'))))?.body).toEqual(MARKED);
    expect(sent).toEqual([]);
    attach({ sessionId: 'S' });
    await vi.waitFor(() => {
      expect(sent).toEqual(['Target.detachFromTarget']);
    });
  });
});

describe('markedText', () => {
  it('marks only text that is read otherwise in another encoding', () => {
    expect(markedText(Buffer.from('plain'))).toEqual(Buffer.from('plain'));
    expect(markedText(SENT)).toEqual(SENT);
    expect(markedText(MARKED)).toEqual(MARKED);
    expect(markedText(Buffer.from('Привет'))).toEqual(MARKED);
  });
});
