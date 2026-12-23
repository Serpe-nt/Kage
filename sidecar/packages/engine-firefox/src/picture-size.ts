/**
 * How large a picture Firefox draws (F333). Its driver refuses a larger one
 * before it draws anything, by two limits, both in device pixels; a Firefox
 * persona has one of them to a CSS pixel (`fingerprint.ts`).
 */

/** Most pixels of one side of a picture. */
const MAX_SIDE = 32_767;
/**
 * Most pixels of the first part of a larger page. The driver draws more;
 * this much fits in one of its answers whatever the page shows
 * (engine-core's `driver-pipe.ts`).
 */
const MAX_PART = 48_000_000;

/** A size in CSS pixels. */
export interface PictureSize {
  readonly width: number;
  readonly height: number;
}

/** The size of the document, as the driver takes it for a full-page picture. */
export const READ_DOCUMENT_SIZE = `(() => {
  const parts = [document.documentElement, document.body].filter((part) => part !== null);
  const most = (side) =>
    Math.max(1, ...parts.flatMap((part) => ['scroll', 'offset', 'client'].map((kind) => part[kind + side] || 0)));
  return { width: most('Width'), height: most('Height') };
})()`;

/** Whether the driver refused a picture for its size. */
export function isTooLarge(thrown: unknown): boolean {
  return (
    thrown instanceof Error &&
    /Cannot take screenshot (larger|with more) than \d/.test(thrown.message)
  );
}

/** The first part of a page that is taken where the whole is too large: as wide as it can be, then as tall. */
export function pictureOf(page: PictureSize): PictureSize {
  const width = Math.min(page.width, MAX_SIDE);
  return { width, height: Math.min(page.height, MAX_SIDE, Math.floor(MAX_PART / width)) };
}
