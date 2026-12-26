/**
 * The pages whose answer ended before it was whole.
 *
 * Where a connection ends in good order half way through an answer, Firefox
 * shows what came as if it were the page. Of an answer in chunks its driver
 * says that it failed; of one that came short of its `Content-Length` it
 * says that it ended well, and only the bytes that came tell (F516). A head
 * that broke off it takes as far as it came, and shows an empty page: there
 * too only their number tells.
 */
import type { DriverMessage } from '@kage/engine-core';

/** What Firefox itself calls an answer in chunks that ends without its last one. */
const CUT_SHORT = 'NS_ERROR_NET_PARTIAL_TRANSFER';

/** The most answers kept: a tab that closes meanwhile never says how its own ended. */
const KEPT = 256;

/**
 * How long the forwarder's word is that a tunnel is open (`HTTP/1.1 200
 * Connection established`, kage-scheduler's `forwarder.rs`). Firefox counts it
 * with the first answer that comes through the tunnel.
 */
const TUNNEL_OPENED = 39;

/** One header line. */
interface Line {
  readonly name: string;
  readonly value: string;
}

/** What the messages about a request say, as far as it is read here. */
interface Told {
  readonly requestId?: string;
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

/**
 * How many bytes the site said that its page has, as sent; where the page ends
 * with its connection, how many its head has. `null` where what came is not to
 * be held against anything.
 */
type Length = number | { readonly head: number } | null;

/** How many bytes the head has that Firefox read, written as servers write one, to its empty line. */
function headSize({ status = 0, statusText = '', headers = [] }: Told): number {
  const lines = headers.map(({ name, value }) => `${name}: ${value}`);
  return [`HTTP/1.1 ${status} ${statusText}`, ...lines, '', ''].join('\r\n').length;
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
    return status < 400 ? { head: headSize(told) } : null;
  }
  return /^\d+$/.test(length) ? Number(length) : null;
}

/** Whether less came of an answer than its head said, or only a head, and that not whole. */
function cameShort(length: Length, end: Told): boolean {
  const { transferSize = 0, encodedBodySize, protocolVersion = '' } = end;
  // Nothing at all came over the network of one it had already.
  if (length === null || encodedBodySize === undefined || transferSize === 0) {
    return false;
  }
  if (typeof length === 'number') {
    return encodedBodySize < length;
  }
  // HTTP/2 and later have no head that breaks off. One written in a way no
  // server is known to write it counts as broken off: its page is empty.
  return (
    encodedBodySize === 0 &&
    /^http\/1/i.test(protocolVersion) &&
    ![length.head, length.head + TUNNEL_OPENED].includes(transferSize)
  );
}

/** The answers to the tabs' own requests for a page, of one browser. */
export class CutAnswers {
  /** The length each has by its head, by the driver's id; `null` until it is known, or for good. */
  private readonly lengths = new Map<string, Length>();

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
        this.lengths.set(id, null);
        const [oldest] = this.lengths.keys();
        if (this.lengths.size > KEPT && oldest !== undefined) {
          this.lengths.delete(oldest);
        }
      }
    } else if (method === 'Network.responseReceived') {
      if (this.lengths.has(id)) {
        this.lengths.set(id, lengthOf(told));
      }
    } else if (method === 'Network.requestFinished' || method === 'Network.requestFailed') {
      const length = this.lengths.get(id) ?? null;
      this.lengths.delete(id);
      if (method === 'Network.requestFinished' && cameShort(length, told)) {
        Object.assign(message, {
          method: 'Network.requestFailed',
          params: { requestId: id, errorCode: CUT_SHORT },
        });
      }
    }
  }
}
