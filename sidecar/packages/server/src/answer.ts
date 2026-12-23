/**
 * What JSON makes of half a character pair, and of the backslashes that may
 * come before it: each of the text's own is two in JSON, and what follows
 * them is the text's own too.
 */
const ESCAPES = /(?:\\\\)+|\\ud[89a-f][0-9a-f]{2}/g;

/**
 * A value as the JSON of an answer. Half a character pair, which a script
 * can write into every text a page has, is U+FFFD in it, as in UTF-8: JSON
 * spells one as an escape, and Kage reads no answer that holds one (F370).
 * Everything else is what `JSON.stringify` writes, byte for byte.
 */
export function answerText(value: unknown): string {
  const text = JSON.stringify(value);
  return text.includes('\\ud')
    ? text.replace(ESCAPES, (escape) => (escape.startsWith('\\\\') ? escape : '\ufffd'))
    : text;
}
