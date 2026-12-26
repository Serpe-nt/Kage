/** How much of a page one picture of Chrome's holds (F578). */
import { describe, expect, it } from 'vitest';

import { pictureOf } from './picture-size.js';

describe('the size of a full-page picture', () => {
  it.each([
    ['a page that fits', { width: 1920, height: 16_384 }, 'png', 1, 1920, 16_384],
    ['a taller one', { width: 1920, height: 16_385 }, 'jpeg', 1, 1920, 16_384],
    ['a WebP, whose sides are shorter', { width: 1920, height: 16_384 }, 'webp', 1, 1920, 16_383],
    ['a wide page', { width: 20_000, height: 1000 }, 'png', 1, 16_384, 1000],
    ['a wide and tall page', { width: 16_000, height: 9000 }, 'png', 1, 16_000, 3000],
    ['two device pixels to a CSS pixel', { width: 1000, height: 9000 }, 'png', 2, 1000, 8192],
  ] as const)('is right for %s', (_what, page, format, dpr, width, height) => {
    expect(pictureOf(page, format, dpr)).toEqual({ width, height });
  });
});
