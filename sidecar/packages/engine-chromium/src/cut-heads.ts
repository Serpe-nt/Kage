/**
 * The pages whose answer ended inside its head.
 *
 * Where a connection ends before a head is whole, Chrome fails a page asked
 * for over `https`. Over plain `http` it takes the head as far as it came and
 * shows an empty page, as Firefox does; its debugger says that the answer
 * ended well, and only the bytes that came tell (F516).
 */
import type { DriverMessage } from '@kage/engine-core';

/** What Chrome itself calls such an answer over `https`. */
const HEAD_CUT = 'net::ERR_RESPONSE_HEADERS_TRUNCATED';

/** The most answers kept: a tab that closes meanwhile never says how its own ended. */
const KEPT = 256;

/** What the messages about a request say, as far as it is read here. */
interface Told {
  readonly requestId?: string;
  readonly type?: string;
  readonly timestamp?: number;
  /** Of the head as the network had it. */
  readonly statusCode?: number;
  readonly headersText?: string;
  /** Of the answer as the page has it. */
  readonly response?: {
    readonly status?: number;
    readonly fromDiskCache?: boolean;
    readonly fromServiceWorker?: boolean;
  };
  /** How much of a body came with this message. */
  readonly dataLength?: number;
  /** How many bytes came in all, the head's included. */
  readonly encodedDataLength?: number;
}

/** What is known of the answer to one request for a page. */
interface Answer {
  /**
   * The status of the latest head from the network, its size and how many
   * line ends it has, its empty line's included.
   */
  head: { readonly status: number; readonly size: number; readonly ends: number } | null;
  /** The status of the page, where the network gave it just now. */
  status: number | null;
}

/** The answers to requests for a page, of one browser. */
export class CutHeads {
  /** By the debugger's session and its id of the request: each session is told everything. */
  private readonly answers = new Map<string, Answer>();

  /**
   * Hears a message of the browser before the driver does. The one that says
   * that a page's answer ended well, though not even its head came whole, is
   * made the one that says that it failed, as Chrome says over `https`.
   * Nothing is asked of the browser, and nothing changes there.
   */
  heard(message: DriverMessage): void {
    const { method, sessionId = '' } = message;
    const told = (message.params ?? {}) as Told;
    if (method?.startsWith('Network.') !== true || told.requestId === undefined) {
      return;
    }
    const key = `${sessionId}/${told.requestId}`;
    if (method === 'Network.requestWillBeSent') {
      if (told.type === 'Document') {
        this.answers.delete(key);
        this.answers.set(key, { head: null, status: null });
        const [oldest] = this.answers.keys();
        if (this.answers.size > KEPT && oldest !== undefined) {
          this.answers.delete(oldest);
        }
      }
      return;
    }
    const answer = this.answers.get(key);
    if (answer === undefined) {
      return;
    }
    if (method === 'Network.responseReceivedExtraInfo') {
      // Chrome writes the head it read anew, each line as it came and with
      // its end: longer than what came where that broke off.
      answer.head =
        told.headersText === undefined
          ? null
          : {
              status: told.statusCode ?? 0,
              size: Buffer.byteLength(told.headersText, 'latin1'),
              ends: told.headersText.split('\r\n').length - 1,
            };
    } else if (method === 'Network.responseReceived') {
      const { status, fromDiskCache, fromServiceWorker } = told.response ?? {};
      answer.status =
        fromDiskCache === true || fromServiceWorker === true ? null : (status ?? null);
    } else if (method === 'Network.dataReceived') {
      if ((told.dataLength ?? 0) > 0) {
        // A body came, so the head before it was whole.
        this.answers.delete(key);
      }
    } else if (method === 'Network.loadingFinished' || method === 'Network.loadingFailed') {
      this.answers.delete(key);
      if (method === 'Network.loadingFinished' && isCut(answer, told.encodedDataLength ?? 0)) {
        Object.assign(message, {
          method: 'Network.loadingFailed',
          params: {
            requestId: told.requestId,
            timestamp: told.timestamp,
            type: 'Document',
            errorText: HEAD_CUT,
            canceled: false,
          },
        });
      }
    }
  }
}

/**
 * How many bytes at most a head lacks that broke off, against the one Chrome
 * makes of it: the end of its last line and the empty line.
 */
const LACKING = 4;

/**
 * Whether less came of an answer than the head that Chrome read of it. One
 * whose lines end with a bare line feed is whole, a byte shorter for each: no
 * break leaves so many out, or nobody can tell (F612).
 */
function isCut({ head, status }: Answer, came: number): boolean {
  // The head may be of another answer than the page: of the `304` to a kept one.
  if (head === null || head.status !== status || came === 0) {
    return false;
  }
  const lacking = head.size - came;
  return lacking > 0 && lacking <= LACKING && lacking !== head.ends;
}
