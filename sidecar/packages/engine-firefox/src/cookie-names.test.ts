import { describe, expect, it } from 'vitest';

import { cookieNameForDriver, cookieNameFromDriver } from './cookie-names.js';

describe('the name of a cookie at the driver (F399)', () => {
  // As the pinned Firefox lists them, a character for each byte it sends.
  it.each([
    ['sid', 'sid'],
    ['gr\u00f6\u00dfe', 'gr\u00c3\u00b6\u00c3\u009fe'],
    ['\u20ac', '\u00e2\u0082\u00ac'],
    ['\u{1f600}', '\u00f0\u009f\u0098\u0080'],
    ['\ufeffsid', '\u00ef\u00bb\u00bfsid'],
    // What a name read wrongly once looks like is a name as well.
    ['\u00c3\u00b6', '\u00c3\u0083\u00c2\u00b6'],
    ['', ''],
  ])('is its UTF-8, both ways: %j', (name, listed) => {
    expect(cookieNameFromDriver(listed)).toBe(name);
    expect(cookieNameForDriver(name)).toBe(listed);
  });

  it('is no text where its bytes are no UTF-8, and stays another one for other bytes', () => {
    const names = ['gr\u00f6\u00dfe', 'gr\u00f6\u00dee', '\u00c3'].map(cookieNameFromDriver);
    expect(names.map((name) => name.isWellFormed())).toEqual([false, false, false]);
    expect(new Set(names).size).toBe(3);
  });
});
