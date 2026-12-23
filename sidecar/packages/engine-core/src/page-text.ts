import { createHash, randomBytes } from 'node:crypto';

import { MAX_TITLE_LENGTH, MAX_URL_LENGTH } from '@kage/contract';

/**
 * How much of a page's text a read brings back. Every read cuts its text in
 * the page, by the expressions here and next to the session's own reads.
 */

/** Longest address a read brings back: the longest one Chrome loads. */
export const ADDRESS_LIMIT = 2 * 1024 * 1024;

/** Most characters the names and values of one storage area are read to: what a browser keeps for a site. */
export const STORAGE_AREA_LIMIT = 10 * 1024 * 1024;

/** Most characters one evaluation brings back of a document; a longer one comes in parts. */
const DOCUMENT_PART = 8_000_000;
/** How often a document is read anew when the page went on to another between two parts. */
const DOCUMENT_ATTEMPTS = 8;

/**
 * A statement that defines `cut(text, length)`: the first characters of a
 * text, as JSON can carry them: no half of a character pair, at the end or
 * anywhere. Empty for what is no text: a page can name an element so that
 * it stands in the place of a member of its document.
 */
export const CUT = `const cut = (text, length) => {
    if (typeof text !== 'string') return '';
    const near = text.slice(0, length + 1);
    const sound = typeof near.toWellFormed === 'function' ? near.toWellFormed() : near;
    const short = sound.slice(0, length);
    const last = short.charCodeAt(short.length - 1);
    return sound.length > length && last >= 0xd800 && last <= 0xdbff ? short.slice(0, -1) : short;
  };`;

/** Reads the title of the document, up to {@link MAX_TITLE_LENGTH} characters. */
export const READ_TITLE = `(() => {
  ${CUT}
  return cut(document.title, ${MAX_TITLE_LENGTH});
})()`;

/** A part of a document, and where the next one starts; `null` after the last. */
export interface DocumentPart {
  readonly text: string;
  readonly next: number | null;
}

/**
 * Statements that define `partOf(html, from)`, a {@link DocumentPart} of at
 * most `length` characters that ends at a whole one. A document with more
 * to come is kept under `slot` in the world of the read, which no page can
 * look into, until its last part was read or {@link readDocument} ends. No
 * timer lets go of it: a page shares the numbers of its timers with every
 * world of its document.
 */
const partOf = (slot: string, length: number) => `const partOf = (html, from) => {
    let end = Math.min(html.length, from + ${length});
    const last = html.charCodeAt(end - 1);
    const after = html.charCodeAt(end);
    if (end < html.length && last >= 0xd800 && last <= 0xdbff && after >= 0xdc00 && after <= 0xdfff) end -= 1;
    const slot = ${JSON.stringify(slot)};
    if (end === html.length) {
      delete globalThis[slot];
      return { text: html.slice(from), next: null };
    }
    globalThis[slot] = html;
    return { text: html.slice(from, end), next: end };
  };`;

/**
 * Reads the document as markup, doctype included, as the drivers serialize
 * it: whole where it takes at most `maxBytes` bytes as UTF-8, else its
 * first characters, which take a little more. Whoever cuts what comes back
 * at `maxBytes` has what a cut of the whole document gives, and sees that
 * there was more. Gives the first {@link DocumentPart} of it.
 */
export const documentExpression = (
  maxBytes: number,
  slot: string,
  length = DOCUMENT_PART,
) => `(() => {
  ${partOf(slot, length)}
  let html = '';
  if (document.doctype) html = new XMLSerializer().serializeToString(document.doctype);
  if (document.documentElement) html += document.documentElement.outerHTML;
  // No character takes more than three bytes for each of its places in a string.
  if (html.length * 3 > ${maxBytes}) {
    // The next character, of four bytes at most, found no room: more than the limit was written.
    const { read } = new TextEncoder().encodeInto(html, new Uint8Array(${maxBytes + 4}));
    html = html.slice(0, read);
  }
  return partOf(html, 0);
})()`;

/** The part of a kept document that starts at `from`; `null` where none is kept. */
export const documentPartExpression = (
  slot: string,
  from: number,
  length = DOCUMENT_PART,
) => `(() => {
  ${partOf(slot, length)}
  const kept = globalThis[${JSON.stringify(slot)}];
  return typeof kept === 'string' ? partOf(kept, ${from}) : null;
})()`;

/**
 * Reads a document by {@link documentExpression}, in as many parts as it
 * takes, all of one moment. Where the page went on to another document
 * between two parts, the read starts again with that one.
 *
 * @param signal ends the read before its next part, and what the page keeps
 *   for it: nobody waits for it.
 */
export async function readDocument(
  evaluate: <T>(expression: string) => Promise<T>,
  maxBytes: number,
  signal?: AbortSignal,
  length = DOCUMENT_PART,
): Promise<string> {
  const slot = `k${randomBytes(12).toString('hex')}`;
  for (let attempt = 0; attempt < DOCUMENT_ATTEMPTS; attempt += 1) {
    const parts: string[] = [];
    let part: DocumentPart | null = await evaluate<DocumentPart>(
      documentExpression(maxBytes, slot, length),
    );
    while (part !== null) {
      parts.push(part.text);
      if (part.next === null) {
        return parts.join('');
      }
      if (signal?.aborted === true) {
        evaluate(`delete globalThis[${JSON.stringify(slot)}]`).catch(() => undefined);
        throw new Error('nobody waits for the document any more');
      }
      // A page that went on keeps nothing: neither its world nor the document is there.
      part = await evaluate<DocumentPart | null>(
        documentPartExpression(slot, part.next, length),
      ).catch(() => null);
    }
    if (signal?.aborted === true) {
      break;
    }
  }
  throw new Error('the document could not be read while the page was navigating');
}

/**
 * The first characters of a text the driver or the browser reported, as a
 * text of their own, never as a part of the one they came in.
 */
export function keptText(text: string, limit: number): string {
  const last = text.charCodeAt(limit - 1);
  const end = text.length > limit && last >= 0xd800 && last <= 0xdbff ? limit - 1 : limit;
  return Buffer.from(text.slice(0, end), 'utf16le').toString('utf16le');
}

/**
 * An address as it is kept to be compared with others: itself, or for one
 * longer than a result names a short word that is the same for the same
 * address and no address itself.
 */
export function addressKey(address: string): string {
  return address.length <= MAX_URL_LENGTH
    ? address
    : `overlong:${createHash('sha256').update(address).digest('hex')}`;
}

/** Whether {@link addressKey} gave this for an address longer than a result names. */
export const isOverlong = (key: string): boolean => key.startsWith('overlong:');
