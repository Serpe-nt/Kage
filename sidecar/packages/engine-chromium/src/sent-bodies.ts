import { isAscii, isUtf8 } from 'node:buffer';

import type { DriverResponse, ReadBody } from '@kage/engine-core';
import type { CDPSession } from 'patchright';

/**
 * The largest document, unpacked, whose sent bytes are asked for; of a
 * larger one Chrome's text is taken. The answer is one message of the
 * browser's, in which a byte takes up to seven, and a browser whose message
 * is longer than 64 MiB is ended (ADR 0016).
 */
export const MAX_SENT_BODY = 8_000_000;
/** How much of what a tab loads Chrome keeps for this, as sent; the oldest goes first. */
const KEPT_BY_CHROME = 16_000_000;
/** How often a PDF is asked for that has not come to its end. */
const LOOK_MS = 100;
/**
 * How long one is waited for that Chrome's viewer may have stopped loading:
 * of a file whose site gives parts it goes on with the parts it shows, and
 * nothing says so.
 */
const IN_PARTS_WAIT_MS = 5000;
/** The types Chrome shows in its own viewer. */
const VIEWED = /^\s*(application|text)\/pdf\s*(;|$)/i;
/** How long Chrome has to answer, a renderer that hangs included. */
const ANSWER_WITHIN_MS = 5000;
/** The documents known at a time: the one that is read, and the one that comes after it. */
const DOCUMENTS = 2;

/** U+FEFF as UTF-8 writes it. */
const MARK = Buffer.from([0xef, 0xbb, 0xbf]);

/** The debugger session on the browser, as far as it is used here. */
export type BrowserSession = Pick<CDPSession, 'send' | 'on' | 'off'>;

/** `Network.requestWillBeSent`, as far as it is read here. */
export interface DocumentAsked {
  readonly requestId: string;
  readonly loaderId?: string;
  readonly frameId?: string;
  readonly type?: string;
}

/** `Network.responseReceived`, as far as it is read here. */
export interface DocumentAnswered {
  readonly requestId: string;
  readonly response: {
    readonly mimeType: string;
    readonly headers: Readonly<Record<string, string>>;
  };
}

interface Answer {
  readonly id?: number;
  readonly result?: unknown;
  readonly error?: { readonly message?: string };
}

interface SentDocument {
  /** How many bytes of it came, unpacked. */
  size: number;
  /** The head of a PDF, which Chrome's viewer shows (F609); `null` for any other document. */
  viewed: Readonly<Record<string, string>> | null;
  /** Whether nobody can have it any more. */
  gone: boolean;
  /** Its bytes once it ended; `null` where Chrome has none to give. */
  readonly bytes: Promise<Buffer | null>;
  readonly ended: (bytes: Promise<Buffer | null> | null) => void;
}

/**
 * A debugger session on one tab that shares nothing with the driver's.
 *
 * Chrome keeps the bodies a session asks it to keep for that session and
 * all below the same root, and answers each of them from there: were the
 * tab's own session used, the driver would be given the sent bytes of a
 * script's answer where it is given text now. A session that is not
 * flattened is a root of its own.
 */
class TabSession {
  private last = 0;
  private readonly waiting = new Map<number, (answer: Answer) => void>();
  private readonly heard = (event: { sessionId: string; message: string }): void => {
    if (event.sessionId === this.id) {
      const answer = JSON.parse(event.message) as Answer;
      this.waiting.get(answer.id ?? 0)?.(answer);
    }
  };

  private constructor(
    private readonly browser: BrowserSession,
    private readonly id: string,
    private readonly withinMs: number,
  ) {
    browser.on('Target.receivedMessageFromTarget', this.heard);
  }

  /** @throws where Chrome refuses, or has not answered in time. */
  static async open(
    browser: BrowserSession,
    targetId: string,
    withinMs: number,
  ): Promise<TabSession> {
    const attached = browser.send('Target.attachToTarget', { targetId, flatten: false });
    let timer: NodeJS.Timeout | undefined;
    const late = new Promise<never>((_resolve, reject) => {
      timer = setTimeout(() => {
        reject(new Error('no answer to Target.attachToTarget'));
      }, withinMs);
    });
    try {
      const { sessionId } = await Promise.race([attached, late]);
      return new TabSession(browser, sessionId, withinMs);
    } catch (error) {
      // One that comes after all is nobody's.
      attached
        .then(({ sessionId }) => browser.send('Target.detachFromTarget', { sessionId }))
        .catch(() => undefined);
      throw error;
    } finally {
      clearTimeout(timer);
    }
  }

  /** @throws where Chrome refuses, or has not answered in time. */
  async send(method: string, params: object): Promise<unknown> {
    this.last += 1;
    const id = this.last;
    let timer: NodeJS.Timeout | undefined;
    try {
      const answered = new Promise<Answer>((resolve, reject) => {
        this.waiting.set(id, resolve);
        timer = setTimeout(() => {
          reject(new Error(`no answer to ${method}`));
        }, this.withinMs);
        this.browser
          .send('Target.sendMessageToTarget', {
            sessionId: this.id,
            message: JSON.stringify({ id, method, params }),
          })
          .catch(reject);
      });
      const { error, result } = await answered;
      if (error !== undefined) {
        throw new Error(error.message ?? `${method} was refused`);
      }
      return result;
    } finally {
      clearTimeout(timer);
      this.waiting.delete(id);
    }
  }

  /** Chrome lets go of all it kept for the session. */
  close(): void {
    this.browser.off('Target.receivedMessageFromTarget', this.heard);
    // A tab that is gone has no session to end.
    this.browser.send('Target.detachFromTarget', { sessionId: this.id }).catch(() => undefined);
  }
}

/**
 * The navigation a response belongs to, by the driver's own side of it:
 * Chrome's debugger names the request of a document by the same id. `null`
 * for the answer to any other request.
 *
 * What is read here is private, and the driver is pinned to one version
 * (patchright-core 1.63.0): without it every document is read as Chrome's
 * text, which a test of the engine notices.
 */
function documentIdOf(response: object): string | null {
  try {
    const { _connection: connection } = response as {
      _connection: { toImpl(of: object): { request(): { _documentId?: string } } };
    };
    return connection.toImpl(response).request()._documentId ?? null;
  } catch {
    // The driver no longer knows the response.
    return null;
  }
}

/**
 * Text Chrome had already read, written as UTF-8, with the byte order mark
 * that says so: whoever reads it, now or from the store, would otherwise
 * read it in the encoding the page declares, a second time (F565).
 */
export function markedText(body: Buffer): Buffer {
  const converted = isUtf8(body) && !isAscii(body) && !body.subarray(0, 3).equals(MARK);
  return converted ? Buffer.concat([MARK, body]) : body;
}

/** The fields of a head by their names in lower case. */
function lowerCased(head: Readonly<Record<string, string>>): Record<string, string> {
  return Object.fromEntries(
    Object.entries(head).map(([name, value]) => [name.toLowerCase(), value]),
  );
}

/**
 * The documents of one tab as the site sent them, only their
 * `Content-Encoding` undone (F565).
 *
 * The driver asks the page's process for a body, and that hands a document
 * over as text it has already read, without its byte order mark. The bytes
 * are gone there. Chrome's network process keeps them when it is asked to
 * (`Network.configureDurableMessages`): nothing is requested again, and
 * nothing in the page takes part. They are asked for as soon as the
 * document ended, since what the page loads after it pushes it out.
 *
 * Chrome has none of a document no network request brought (a service
 * worker's own answer), nor of one that is too large. The driver's text
 * stands in then, as {@link markedText} marks it.
 *
 * Of a PDF the tab gets a page of Chrome's own, whose viewer loads the file
 * beside it (F609). All the tab and the driver tell is of that page: its
 * size, its end, its text. So the file is asked for until it is there, and
 * where it is not to be had nothing stands in.
 */
export class SentBodies {
  private session: Promise<TabSession> | null = null;
  private readonly documents = new Map<string, SentDocument>();

  constructor(
    private readonly browser: BrowserSession,
    /** The tab, whose main frame has the same id. */
    private readonly targetId: string,
    private readonly withinMs = ANSWER_WITHIN_MS,
  ) {}

  /**
   * Says whether documents are asked for as they were sent, before the page
   * is. Settles once Chrome knows; it never fails: where Chrome refuses,
   * every document is the driver's.
   */
  async want(wanted: boolean): Promise<void> {
    if (!wanted) {
      const { session } = this;
      this.session = null;
      for (const document of this.documents.values()) {
        document.gone = true;
        document.ended(null);
      }
      this.documents.clear();
      session?.then(
        (open) => {
          open.close();
        },
        () => undefined,
      );
      return;
    }
    this.session ??= TabSession.open(this.browser, this.targetId, this.withinMs).then(
      async (open) => {
        try {
          await open.send('Network.configureDurableMessages', {
            maxTotalBufferSize: KEPT_BY_CHROME,
          });
          return open;
        } catch (error) {
          open.close();
          throw error;
        }
      },
    );
    const { session } = this;
    await session.catch(() => {
      if (this.session === session) {
        this.session = null;
      }
    });
  }

  /** `Network.requestWillBeSent` of the tab. */
  asked(event: DocumentAsked): void {
    if (
      this.session === null ||
      event.type !== 'Document' ||
      event.frameId !== this.targetId ||
      event.loaderId !== event.requestId
    ) {
      return;
    }
    // The next hop of a redirect goes by the same id.
    const known = this.documents.get(event.requestId);
    if (known !== undefined) {
      known.size = 0;
      known.viewed = null;
      return;
    }
    let ended: SentDocument['ended'] = () => undefined;
    const bytes = new Promise<Buffer | null>((resolve) => {
      ended = resolve;
    });
    this.documents.set(event.requestId, { size: 0, viewed: null, gone: false, bytes, ended });
    for (const [id, old] of this.documents) {
      if (this.documents.size <= DOCUMENTS) {
        break;
      }
      this.documents.delete(id);
      old.gone = true;
      old.ended(null);
    }
  }

  /** `Network.responseReceived` of the tab. */
  answered({ requestId, response }: DocumentAnswered): void {
    const document = this.documents.get(requestId);
    if (document !== undefined && VIEWED.test(response.mimeType)) {
      document.viewed = lowerCased(response.headers);
    }
  }

  /** `Network.dataReceived` of the tab. */
  received(event: { readonly requestId: string; readonly dataLength: number }): void {
    const document = this.documents.get(event.requestId);
    if (document !== undefined) {
      document.size += event.dataLength;
    }
  }

  /** `Network.loadingFinished` of the tab: all of the document is there. */
  finished(event: { readonly requestId: string }): void {
    const document = this.documents.get(event.requestId);
    // How large it is unpacked is known before it is asked for.
    const fits =
      document !== undefined &&
      document.viewed === null &&
      document.size > 0 &&
      document.size <= MAX_SENT_BODY;
    document?.ended(fits ? this.ask(event.requestId) : null);
  }

  /** `Network.loadingFailed` of the tab. */
  failed(event: { readonly requestId: string }): void {
    this.documents.get(event.requestId)?.ended(null);
  }

  /**
   * The body of an answer: a document's as it was sent, any other as the
   * driver has it. `null` for a PDF whose bytes are not to be had.
   *
   * @param signal says that nobody waits for it any more.
   */
  async read(response: DriverResponse, signal?: AbortSignal): Promise<ReadBody | null> {
    const id = documentIdOf(response);
    const document = id === null ? undefined : this.documents.get(id);
    const viewed =
      document?.viewed != null || VIEWED.test(response.headers()['content-type'] ?? '');
    const sent =
      id === null || document === undefined
        ? null
        : document.viewed === null
          ? await document.bytes
          : await this.file(id, document, document.viewed, signal);
    if (sent !== null) {
      return { body: sent, size: sent.byteLength };
    }
    if (id !== null && viewed) {
      return null;
    }
    const text = await response.body();
    const body = id === null ? text : markedText(text);
    return { body, size: body.byteLength };
  }

  /**
   * A PDF, once Chrome's network process has it to its end; until then, and
   * where it was pushed out, Chrome only says that it has none. How large it
   * is unpacked nobody tells, so none that came packed is asked for; of any
   * other Chrome keeps no more than fits in its answer.
   */
  private async file(
    requestId: string,
    document: SentDocument,
    head: Readonly<Record<string, string>>,
    signal?: AbortSignal,
  ): Promise<Buffer | null> {
    const packed = !/^\s*(identity\s*)?$/i.test(head['content-encoding'] ?? '');
    if (packed || Number(head['content-length'] ?? 0) > KEPT_BY_CHROME) {
      return null;
    }
    const inParts = /bytes/i.test(head['accept-ranges'] ?? '');
    const until = inParts ? Date.now() + IN_PARTS_WAIT_MS : Number.POSITIVE_INFINITY;
    const over = () => document.gone || signal?.aborted === true || Date.now() >= until;
    for (;;) {
      const bytes = await this.ask(requestId);
      if (bytes !== null || over()) {
        return bytes;
      }
      await new Promise((resolve) => setTimeout(resolve, LOOK_MS));
    }
  }

  /**
   * On a session that asked Chrome to keep bodies the page's process keeps
   * none, so what it answers is never text: it is what was sent, or an error.
   */
  private async ask(requestId: string): Promise<Buffer | null> {
    try {
      const session = await this.session;
      const answer = (await session?.send('Network.getResponseBody', { requestId })) as
        { body: string; base64Encoded: boolean } | undefined;
      return answer === undefined
        ? null
        : Buffer.from(answer.body, answer.base64Encoded ? 'base64' : 'utf8');
    } catch {
      return null;
    }
  }
}
