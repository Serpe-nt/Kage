/**
 * How large a picture of a page Chrome draws (F578). It refuses none: from
 * {@link MAX_SIDE} on the picture shows something else than the page, its
 * beginning again or nothing, and Chrome does not say so. A larger page is
 * asked for in its first part.
 */
import type { ScreenshotFormat } from '@kage/contract';

/** Most device pixels of one side of a picture. */
const MAX_SIDE = 16_384;
/** Most of one side a WebP file can hold. */
const MAX_WEBP_SIDE = 16_383;
/**
 * Most device pixels in all: as many fit in one of the browser's answers
 * whatever the page shows (engine-core's `driver-pipe.ts`).
 */
const MAX_PIXELS = 48_000_000;

/** A size in CSS pixels. */
export interface PictureSize {
  readonly width: number;
  readonly height: number;
}

/**
 * What a full-page picture holds of a page: all of it where Chrome draws it,
 * else its first part, as wide as it can be, then as tall.
 *
 * @param dpr device pixels to a CSS pixel.
 */
export function pictureOf(page: PictureSize, format: ScreenshotFormat, dpr: number): PictureSize {
  const side = Math.floor((format === 'webp' ? MAX_WEBP_SIDE : MAX_SIDE) / dpr);
  const width = Math.min(page.width, side);
  const most = Math.floor(MAX_PIXELS / (width * dpr * dpr));
  return { width, height: Math.min(page.height, side, most) };
}
