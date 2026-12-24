import { exportedCookies, unseenKeys } from '@kage/engine-core';
import { describe, expect, it } from 'vitest';

import { listedCookie } from './listed-cookie.js';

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
