import { PARTS, type Box, type ElementLook, type Point } from '../behavior/index.js';

/** An element that nothing hides, as a page of a test shows it in a window of `size`; `null` for no element. */
export function seenLook(
  box: Box | null,
  at: Point | null,
  size: { readonly width: number; readonly height: number },
): ElementLook | null {
  if (box === null) {
    return null;
  }
  const [left, top] = [Math.max(0, box.x), Math.max(0, box.y)];
  const width = Math.min(size.width, box.x + box.width) - left;
  const height = Math.min(size.height, box.y + box.height) - top;
  const shown = width > 0 && height > 0 ? { x: left, y: top, width, height } : null;
  return {
    box,
    y: box.y,
    shown,
    visible: true,
    disabled: false,
    first: null,
    inward: null,
    beside: null,
    takes: shown === null ? [] : Array.from({ length: PARTS * PARTS }, () => true),
    cover: null,
    outward: null,
    on:
      shown !== null &&
      at !== null &&
      at.x >= left - 1 &&
      at.x <= left + width + 1 &&
      at.y >= top - 1 &&
      at.y <= top + height + 1,
    through: false,
    felt: true,
    keys: 0,
  };
}
