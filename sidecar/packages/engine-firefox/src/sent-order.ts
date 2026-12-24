import type { Cookie } from '@kage/contract';

import { cookieNameFromDriver } from './cookie-names.js';

/** Hosts whose order is kept; the one asked longest ago goes first. */
const MOST_HOSTS = 64;

/** Names kept of one host: more than Firefox keeps cookies of a site. */
const MOST_NAMES = 512;

/**
 * Names in the order their cookies are sent in, each with how many of the
 * same name come after it: a site can have one name at several paths, and
 * the shortest path, sent last, is the one most requests carry.
 */
function keysOf(names: readonly string[]): string[] {
  const after = new Map<string, number>();
  return names
    .toReversed()
    .map((name) => {
      const count = after.get(name) ?? 0;
      after.set(name, count + 1);
      return `${String(count)} ${name}`;
    })
    .toReversed();
}

/** `sent`, and what `before` had besides, each behind what it was behind. */
function merged(before: readonly string[], sent: readonly string[]): string[] {
  const order = [...sent];
  let at = 0;
  for (const key of before) {
    const place = order.indexOf(key);
    if (place >= 0) {
      at = place + 1;
    } else {
      order.splice(at, 0, key);
      at += 1;
    }
  }
  return order.length > MOST_NAMES ? [...sent] : order;
}

const hostOf = (url: string): string | null => URL.parse(url)?.hostname.toLowerCase() ?? null;

/**
 * The order Firefox sends a host's cookies in. It lists them in another one:
 * a cookie it wrote again comes last there and keeps its place in what is
 * sent. So the order is read from the requests of the browser itself. Names
 * are kept, never values.
 *
 * Two cookies of one name and path, the host's own and the domain's, may be
 * taken for each other, since a request does not say which is which.
 */
export class SentOrder {
  private readonly hosts = new Map<string, readonly string[]>();

  /** A request of the browser, with its `Cookie` header as the driver has it. */
  note(url: string, header: string | undefined): void {
    const host = hostOf(url);
    if (host === null || header === undefined) {
      return;
    }
    const names = header.split('; ').map((crumb) => crumb.split('=', 1)[0] ?? '');
    const order = merged(this.hosts.get(host) ?? [], keysOf(names.map(cookieNameFromDriver)));
    this.hosts.delete(host);
    this.hosts.set(host, order);
    for (const oldest of this.hosts.keys()) {
      if (this.hosts.size <= MOST_HOSTS) {
        break;
      }
      this.hosts.delete(oldest);
    }
  }

  /**
   * The listed cookies of an origin as they are sent: the longest path
   * first, then as the browser's requests had them. What none had came
   * since, and is last, as listed.
   */
  sorted(origin: string, listed: readonly Cookie[]): Cookie[] {
    const byPath = listed.toSorted((a, b) => b.path.length - a.path.length);
    const order = this.hosts.get(hostOf(origin) ?? '') ?? [];
    const rank = (key: string): number => {
      const place = order.indexOf(key);
      return place < 0 ? order.length : place;
    };
    return keysOf(byPath.map(({ name }) => name))
      .map((key, index) => ({ cookie: byPath[index], rank: rank(key) }))
      .flatMap(({ cookie, rank }) => (cookie === undefined ? [] : [{ cookie, rank }]))
      .toSorted((a, b) => b.cookie.path.length - a.cookie.path.length || a.rank - b.rank)
      .map(({ cookie }) => cookie);
  }
}
