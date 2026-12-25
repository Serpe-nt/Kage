import { exportedCookies, unseenKeys } from '@kage/engine-core';
import { describe, expect, it } from 'vitest';

import { addressesOf, listedCookie, withWholePaths, type ListedCookie } from './listed-cookie.js';

const listed = (name: string, value: string, size: number) =>
  listedCookie({
    name,
    value,
    size,
    domain: 'shop.example',
    path: '/',
    httpOnly: false,
    secure: false,
  });

describe('a cookie as Chrome lists it (F410)', () => {
  // The sizes are the pinned Chrome's.
  it.each([
    ['plain', '1', 6],
    ['', 'noname', 6],
    ['empty', '', 5],
    ['utfvalue', '\u00f6\u20ac\u{1f600}', 17],
    ['utf\u00f6\u{1f600}', '\u00f6', 11],
    ['real', '\ufffd', 7],
    ['half', 'a\ud83dz', 9],
  ])('is as the site wrote it where its size agrees: %j=%j', (name, value, size) => {
    expect(listed(name, value, size)).toMatchObject({ name, value });
  });

  it.each([
    ['value', 'v', 7],
    ['nx', '1', 4],
    ['L1x', 'v', 6],
    ['cut', 'a', 5],
    ['many', 'y\ud83dz', 15],
    ['old', '', 4],
  ])('stays with the browser where the listing lost bytes: %j=%j', (name, value, size) => {
    const held = [listed(name, value, size), listed('sid', '1', 4)];
    const { cookies, leftOut } = exportedCookies(held, 'http://shop.example', new Date());
    expect(cookies.map((cookie) => cookie.name)).toEqual(['sid']);
    expect(leftOut).toBe(1);
    expect(unseenKeys(held).size).toBe(1);
  });
});

describe('the path of a cookie as Chrome lists it (F428)', () => {
  const at = (name: string, path: string, more: Partial<ListedCookie> = {}): ListedCookie => ({
    name,
    value: '1',
    size: name.length + 1,
    domain: 'shop.example',
    path,
    httpOnly: false,
    secure: false,
    ...more,
  });

  it('is asked about once for each address, where the cookie was set', () => {
    const secure = { secure: true, domain: '.shop.example' };
    expect(
      addressesOf([
        at('a', '/'),
        at('b', '/'),
        at('c', '/x', secure),
        at('d', '/', { sourceScheme: 'Secure', sourcePort: 8443 }),
        at('e', '/', { sourceScheme: 'NonSecure', sourcePort: -1 }),
        // No address has these paths, and one in a partition is not asked about.
        at('f', '/\u00f6'),
        at('g', '/a b'),
        at('h', '/a?b'),
        at('i', '/p', { partitionKey: { topLevelSite: 'https://other.example' } }),
      ]),
    ).toEqual(['http://shop.example/', 'https://shop.example/x', 'https://shop.example:8443/']);
  });

  it('makes a cookie Chrome does not send there another one, which stays with it', () => {
    const partitioned = { partitionKey: { topLevelSite: 'https://other.example' } };
    const held = [
      at('sid', '/x'),
      at('cut', '/x'),
      at('own', '/\u00f6'),
      at('p', '/', partitioned),
    ];
    const sent = [at('sid', '/x', { value: 'renewed' }), at('cut', '/x', partitioned)];
    const listing = withWholePaths(held, sent);
    expect(listing.map(({ path }) => path)).toEqual(['/x', '/x\ud800', '/\u00f6', '/']);

    const { cookies, leftOut } = exportedCookies(listing, 'http://shop.example', new Date());
    expect(cookies.map(({ name }) => name)).toEqual(['sid', 'own', 'p']);
    expect(leftOut).toBe(1);
    // Level 1 may have a cookie of that name for the path as listed.
    expect(unseenKeys(listing).has(['shop.example', 'h', '/x', 'cut'].join('\u0000'))).toBe(false);
  });
});
