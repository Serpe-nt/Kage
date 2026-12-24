import type { BrowserCookie } from '@kage/engine-core';

/** A cookie as `Storage.getCookies` lists it. */
export interface ListedCookie extends BrowserCookie {
  /** Bytes of the name and the value, as Chrome keeps and sends them. */
  readonly size: number;
  /** Where the cookie was set: `Secure` for https. */
  readonly sourceScheme?: string;
  /** Not above 0 where Chrome does not know it. */
  readonly sourcePort?: number;
  /** Present on a cookie in a partition. */
  readonly partitionKey?: unknown;
}

/**
 * A listed cookie, with half a character pair in its value where the listing
 * lost something of it (F410): an export leaves out such a cookie, and an
 * import does not replace it (F373).
 *
 * Chrome keeps the bytes a site's header wrote and drops from the listing
 * those that are no UTF-8 (a word in Latin-1). Only its size still counts
 * them. It does not count the path, which can lose bytes as well: see
 * {@link withWholePaths}.
 */
export function listedCookie(cookie: ListedCookie): BrowserCookie {
  const listed = Buffer.byteLength(cookie.name) + Buffer.byteLength(cookie.value);
  return listed === cookie.size ? cookie : { ...cookie, value: `${cookie.value}\ud800` };
}

/**
 * The address a listed cookie's path names, at the place it was set. `null`
 * for a path no address has (`/a b`), which is no page's either way, and for
 * a cookie in a partition, which Chrome sends to some pages only.
 */
function addressOf(cookie: ListedCookie): string | null {
  const { domain, path, secure, sourceScheme, sourcePort = 0, partitionKey } = cookie;
  if (partitionKey !== undefined) {
    return null;
  }
  const scheme = secure || sourceScheme === 'Secure' ? 'https' : 'http';
  const port = sourcePort > 0 ? `:${String(sourcePort)}` : '';
  const text = `${scheme}://${domain.replace(/^\./, '')}${port}`;
  const url = URL.canParse(text + path) ? new URL(text + path) : null;
  return url?.pathname === path && url.search === '' && url.hash === '' ? url.href : null;
}

/** The addresses to ask Chrome's cookies of, to tell which paths it lists whole. */
export function addressesOf(cookies: readonly ListedCookie[]): string[] {
  return [...new Set(cookies.map(addressOf).filter((address) => address !== null))];
}

const keyOf = (cookie: ListedCookie): string =>
  [cookie.domain, cookie.path, cookie.name].join('\u0000');

/**
 * The listed cookies, with half a character pair at the end of a path the
 * listing lost bytes of (F428). Such a cookie is another one than that of
 * the path as listed: Chrome sends it to no page, since an address has those
 * bytes escaped, and no export hands it over.
 *
 * `sent` is what Chrome says it would send to {@link addressesOf} them.
 */
export function withWholePaths(
  cookies: readonly ListedCookie[],
  sent: readonly ListedCookie[],
): ListedCookie[] {
  const whole = new Set(sent.filter((cookie) => cookie.partitionKey === undefined).map(keyOf));
  return cookies.map((cookie) =>
    addressOf(cookie) === null || whole.has(keyOf(cookie))
      ? cookie
      : { ...cookie, path: `${cookie.path}\ud800` },
  );
}
