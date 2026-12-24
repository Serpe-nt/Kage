/**
 * Firefox's driver gives and takes the name of a cookie as the bytes Firefox
 * keeps and sends, a character for each; its value is a text (F399).
 */

const utf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

/**
 * The name a site wrote, from what the driver lists. Bytes that are no UTF-8
 * (a name in Latin-1) are no text Kage could send as Firefox does: each is
 * half a character pair here, and an export leaves out such a cookie (F373).
 */
export function cookieNameFromDriver(listed: string): string {
  try {
    return utf8.decode(Buffer.from(listed, 'latin1'));
  } catch {
    return listed.replace(/[\u0080-\u00ff]/g, (byte) =>
      String.fromCharCode(0xdc00 + byte.charCodeAt(0)),
    );
  }
}

/** A cookie's name as the driver takes it. */
export function cookieNameForDriver(name: string): string {
  return Buffer.from(name, 'utf8').toString('latin1');
}
