import type { Cookie } from '@kage/contract';
import { describe, expect, it } from 'vitest';

import { SentOrder } from './sent-order.js';

const cookie = (name: string, path = '/', value = '1'): Cookie => ({
  name,
  value,
  domain: 'www.example.org',
  host_only: true,
  path,
  secure: false,
  http_only: false,
  same_site: null,
  expires_at: null,
});

const ORIGIN = 'https://www.example.org';
const listed = (order: SentOrder, ...names: string[]) =>
  order
    .sorted(
      ORIGIN,
      names.map((name) => cookie(name)),
    )
    .map(({ name }) => name)
    .join(' ');

describe('the order Firefox sends cookies in', () => {
  it('is that of its requests, whatever the listing says', () => {
    const order = new SentOrder();
    expect(listed(order, 'b', 'c', 'a')).toBe('b c a');
    order.note(`${ORIGIN}/a`, undefined);
    order.note(`${ORIGIN}/a`, 'a=1; b=x=y; c=');
    expect(listed(order, 'b', 'c', 'a')).toBe('a b c');
    // What came since is last, as listed.
    expect(listed(order, 'z', 'b', 'c', 'y', 'a')).toBe('a b c z y');
    // `a` was gone and set again.
    order.note(`${ORIGIN}/a`, 'b=1; c=1; a=1');
    expect(listed(order, 'a', 'c', 'b')).toBe('b c a');
    // Another host's requests, and an address that is none, say nothing.
    order.note('https://example.org/a', 'c=1; b=1; a=1');
    order.note('about:blank', 'c=1; b=1; a=1');
    expect(listed(order, 'a', 'c', 'b')).toBe('b c a');
  });

  it('keeps the place of a cookie a later request did not carry', () => {
    const order = new SentOrder();
    order.note(`${ORIGIN}/a`, 'a=1; strict=1; b=1; c=1');
    order.note(`${ORIGIN}/b`, 'a=1; c=1; d=1');
    expect(listed(order, 'd', 'c', 'b', 'strict', 'a')).toBe('a strict b c d');
  });

  it('puts the longest path first, and tells one name at two paths apart', () => {
    const order = new SentOrder();
    order.note(`${ORIGIN}/s/a`, 'a=deep; b=deep; a=top; b=top');
    order.note(`${ORIGIN}/a`, 'a=top; b=top');
    const sorted = order.sorted(ORIGIN, [
      cookie('b', '/', 'top'),
      cookie('b', '/s', 'deep'),
      cookie('a', '/', 'top'),
      cookie('a', '/s', 'deep'),
    ]);
    expect(sorted.map(({ name, path }) => name + path)).toEqual(['a/s', 'b/s', 'a/', 'b/']);
  });

  it('reads a name as the listing has it, and has a bound', () => {
    const order = new SentOrder();
    order.note(`${ORIGIN}/a`, 'gr\u00c3\u00b6\u00c3\u009fe=1; a=1');
    expect(listed(order, 'a', 'gr\u00f6\u00dfe')).toBe('gr\u00f6\u00dfe a');
    for (let index = 0; index < 600; index += 1) {
      order.note(`${ORIGIN}/a`, `n${String(index)}=1; a=1`);
    }
    expect(listed(order, 'a', 'n599')).toBe('n599 a');
    expect(listed(order, 'n0', 'a')).toBe('a n0');
    for (let index = 0; index < 64; index += 1) {
      order.note(`https://h${String(index)}.example.org/`, 'a=1');
    }
    expect(listed(order, 'a', 'n599')).toBe('a n599');
  });
});
