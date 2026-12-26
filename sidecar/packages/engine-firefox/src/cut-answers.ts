/**
 * The pages whose answer ended before it was whole.
 *
 * Where a connection ends in good order half way through an answer, Firefox
 * shows what came as if it were the page. Of an answer in chunks its driver
 * says that it failed where its status is a `2xx`, and of any other status
 * that it ended well, which nothing here can tell (F621). Of one that came
 * short of its `Content-Length` it says that it ended well, and only the bytes
 * that came tell (F516). A head that broke off it takes as far as it came, and
 * shows an empty page: there too only their number tells, where it tells
 * anything (F612).
 */
import type { DriverMessage } from '@kage/engine-core';

/** What Firefox itself calls an answer in chunks that ends without its last one. */
const CUT_SHORT = 'NS_ERROR_NET_PARTIAL_TRANSFER';

/** The most answers kept: a tab that closes meanwhile never says how its own ended. */
const KEPT = 256;

/**
 * How long the forwarder's word is that a tunnel is open (`TUNNEL_OPENED` in
 * kage-scheduler's `forwarder.rs`), which is the same whatever the proxy behind
 * it said (F645). Firefox counts it with the first answer that comes through
 * the tunnel. A page over plain `http` comes through none.
 */
const TUNNEL_OPENED = 39;

/**
 * How many bytes a head lacks that broke off, against the one Firefox makes of
 * it: the end of its last line and the empty line where that came to a stop
 * inside a value, the empty line alone where it stopped after a line.
 */
const LACKING = [4, 2];

/** One header line. */
interface Line {
  readonly name: string;
  readonly value: string;
}

/** What the messages about a request say, as far as it is read here. */
interface Told {
  readonly requestId?: string;
  readonly url?: string;
  readonly cause?: string;
  readonly fromCache?: boolean;
  readonly fromServiceWorker?: boolean;
  readonly status?: number;
  readonly statusText?: string;
  readonly headers?: readonly Line[];
  readonly transferSize?: number;
  readonly encodedBodySize?: number;
  readonly protocolVersion?: string;
}

/** The head Firefox read, written as servers write one. */
interface Head {
  /** Its bytes, to its empty line. */
  readonly size: number;
  /** How many header lines it has. */
  readonly lines: number;
}

/**
 * How many bytes the site said that its page has, as sent; where the page ends
 * with its connection, its head. `null` where what came is not to be held
 * against anything.
 */
type Length = number | Head | null;

/**
 * The head Firefox read. It holds one value per name: lines it joined with a
 * line feed (`Set-Cookie`) are lines again here. Those it joined with a comma
 * look like one, so that a head may have had more bytes than this says.
 */
function headOf({ status = 0, statusText = '', headers = [] }: Told): Head {
  const lines = headers.flatMap(({ name, value }) =>
    value.split('\n').map((each) => `${name}: ${each}`),
  );
  const written = [`HTTP/1.1 ${status} ${statusText}`, ...lines, '', ''].join('\r\n');
  return { size: written.length, lines: lines.length };
}

/**
 * Whether so many bytes are those of a head that broke off. Only what a break
 * leaves counts: more bytes say nothing (lines Firefox joined or left out),
 * and so do as many fewer as there are lines that a server wrote without the
 * space after the colon, or ended with a bare line feed (F612).
 */
function brokeOff({ size, lines }: Head, came: number): boolean {
  return LACKING.some(
    (lacking) => came === size - lacking && ![lines, lines + 2].includes(lacking),
  );
}

/**
 * The length an answer has by its head. It is `null` for one without a page,
 * for a part of one, for one the site did not give just now, and for one in
 * chunks, whose end the browser itself knows.
 */
function lengthOf(told: Told): Length {
  const { fromCache, fromServiceWorker, status = 0, headers = [] } = told;
  const holdsPage = (status >= 200 && status < 204) || status >= 400;
  if (!holdsPage || fromCache === true || fromServiceWorker === true) {
    return null;
  }
  const valueOf = (name: string) => headers.find((line) => line.name.toLowerCase() === name)?.value;
  // Beside a `Transfer-Encoding` the length says nothing (RFC 9112 §6.3).
  if (valueOf('transfer-encoding') !== undefined) {
    return null;
  }
  const length = valueOf('content-length')?.trim();
  if (length === undefined) {
    // Of an empty error answer Firefox shows a page of its own (F189).
    return status < 400 ? headOf(told) : null;
  }
  return /^\d+$/.test(length) ? Number(length) : null;
}

/** What is known of the answer to one request for a page. */
interface Answer {
  /** Whether it may come through a tunnel. */
  readonly tunnelled: boolean;
  /** The length it has by its head; `null` until it is known, or for good. */
  length: Length;
}

/** Whether less came of an answer than its head said, or only a head, and that not whole. */
function cameShort({ length, tunnelled }: Answer, end: Told): boolean {
  const { transferSize = 0, encodedBodySize, protocolVersion = '' } = end;
  // Nothing at all came over the network of one it had already.
  if (length === null || encodedBodySize === undefined || transferSize === 0) {
    return false;
  }
  if (typeof length === 'number') {
    return encodedBodySize < length;
  }
  // HTTP/2 and later have no head that breaks off.
  return (
    encodedBodySize === 0 &&
    /^http\/1/i.test(protocolVersion) &&
    (brokeOff(length, transferSize) ||
      (tunnelled && brokeOff(length, transferSize - TUNNEL_OPENED)))
  );
}

/** The answers to the tabs' own requests for a page, of one browser. */
export class CutAnswers {
  /** By the driver's id of the request. */
  private readonly answers = new Map<string, Answer>();

  /**
   * Hears a message of the browser before the driver does. The one that says
   * that a page's answer ended well, though it came short of its length, is
   * made the one that says that it failed: the driver then tells both kinds
   * of a cut answer alike. Nothing is asked of the browser, and nothing
   * changes there.
   */
  heard(message: DriverMessage): void {
    const { method } = message;
    const told = (message.params ?? {}) as Told;
    const id = told.requestId;
    if (id === undefined) {
      return;
    }
    if (method === 'Network.requestWillBeSent') {
      if (told.cause === 'TYPE_DOCUMENT') {
        this.answers.set(id, { tunnelled: !/^http:/i.test(told.url ?? ''), length: null });
        const [oldest] = this.answers.keys();
        if (this.answers.size > KEPT && oldest !== undefined) {
          this.answers.delete(oldest);
        }
      }
    } else if (method === 'Network.responseReceived') {
      const answer = this.answers.get(id);
      if (answer !== undefined) {
        answer.length = lengthOf(told);
      }
    } else if (method === 'Network.requestFinished' || method === 'Network.requestFailed') {
      const answer = this.answers.get(id);
      this.answers.delete(id);
      if (method === 'Network.requestFinished' && answer !== undefined && cameShort(answer, told)) {
        Object.assign(message, {
          method: 'Network.requestFailed',
          params: { requestId: id, errorCode: CUT_SHORT },
        });
      }
    }
  }
}
