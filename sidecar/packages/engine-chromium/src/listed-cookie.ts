import type { BrowserCookie } from '@kage/engine-core';

/** A cookie as `Storage.getCookies` lists it. */
export interface ListedCookie extends BrowserCookie {
  /** Bytes of the name and the value, as Chrome keeps and sends them. */
  readonly size: number;
}

/**
 * A listed cookie, with half a character pair in its value where the listing
 * lost something of it (F410): an export leaves out such a cookie, and an
 * import does not replace it (F373).
 *
 * Chrome keeps the bytes a site's header wrote and drops from the listing
 * those that are no UTF-8 (a word in Latin-1). Only its size still counts
 * them. It does not count the path, which can lose bytes as well.
 */
export function listedCookie(cookie: ListedCookie): BrowserCookie {
  const listed = Buffer.byteLength(cookie.name) + Buffer.byteLength(cookie.value);
  return listed === cookie.size ? cookie : { ...cookie, value: `${cookie.value}\ud800` };
}
