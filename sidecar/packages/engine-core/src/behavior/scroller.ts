import type { Point } from './device.js';

/**
 * What a turn of the wheel scrolls (F530). A page may scroll as a whole, or
 * stand still and scroll in a box that fills its window, as many an app
 * does; and any page may have a smaller box that takes the wheel for itself
 * while the pointer rests on it.
 *
 * All of it is found from what lies at points of the window, as a person
 * finds it: a box nobody sees, or one with a dialog over it, is none.
 */

/** Rows, and columns, of points at which the box of a page is looked for. */
const POINTS = 7;

/** Of {@link POINTS} squared: a box under fewer points is a part of its page, not what the page is read in. */
const POINTS_OF_PAGE = 17;

/** A document, or a box, with less than this to scroll stands still (CSS pixels). */
const STILL_PX = 8;

const SCROLLING = `
  const top = document.documentElement;
  const styles = new Map();
  const styleOf = (node) => {
    if (!styles.has(node)) styles.set(node, getComputedStyle(node));
    return styles.get(node);
  };
  // What the body says of its overflow is the window's, where the document says nothing.
  const lends = styleOf(top).overflowX === 'visible' && styleOf(top).overflowY === 'visible';
  const hitAt = (x, y) => {
    let hit = document.elementFromPoint(x, y);
    for (let depth = 0; hit && hit.shadowRoot && depth < 16; depth += 1) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    return hit;
  };
  const wayOf = (node) => node.scrollHeight - node.clientHeight;
  // One that begins at its end counts backwards from there.
  const doneOf = (node) => node.scrollTop < 0 || styleOf(node).flexDirection === 'column-reverse' ? wayOf(node) + node.scrollTop : node.scrollTop;
  const scrolls = (node) => wayOf(node) > ${String(STILL_PX)} && /auto|scroll/.test(styleOf(node).overflowY);
  // The boxes that scroll around what was hit, from the inside out.
  const boxesAt = (hit) => {
    const boxes = [];
    for (let node = hit; node && node !== top && !(node === document.body && lends); ) {
      if (scrolls(node)) boxes.push(node);
      // What the window holds in its place scrolls with no box around it.
      if (styleOf(node).position === 'fixed') break;
      node = node.assignedSlot || node.parentElement || node.getRootNode().host || null;
    }
    return boxes;
  };
  // The box the page is read in; null where the document itself scrolls, or nothing does.
  const boxOfPage = () => {
    const flow = styleOf(lends && document.body ? document.body : top).overflowY;
    if (!/hidden|clip/.test(flow) && top.scrollHeight - innerHeight > ${String(STILL_PX)}) return null;
    const under = new Map();
    for (let part = 0; part < ${String(POINTS * POINTS)}; part += 1) {
      const x = ((part % ${String(POINTS)}) + 0.5) * innerWidth / ${String(POINTS)};
      const y = (Math.floor(part / ${String(POINTS)}) + 0.5) * innerHeight / ${String(POINTS)};
      for (const box of boxesAt(hitAt(x, y))) under.set(box, (under.get(box) ?? 0) + 1);
    }
    let best = null;
    for (const [box, points] of under) if (points >= ${String(POINTS_OF_PAGE)} && (best === null || points > under.get(best))) best = box;
    return best;
  };
`;

/** Reads the {@link ScrollBox} of a page; `null` where the document itself scrolls, or nothing does. Only reads. */
export const READ_SCROLL_BOX = `(() => {
  ${SCROLLING}
  const box = boxOfPage();
  if (box === null) return null;
  const rect = box.getBoundingClientRect();
  const [left, above] = [Math.max(0, rect.left), Math.max(0, rect.top)];
  return {
    over: { x: left, y: above, width: Math.min(innerWidth, rect.right) - left, height: Math.min(innerHeight, rect.bottom) - above },
    at: Math.round(doneOf(box)),
    end: wayOf(box),
  };
})()`;

/**
 * Says of points of the window whether the wheel, turned there, scrolls the
 * page (or the box it is read in), and not something else: a box that has a
 * way to go, or keeps what is left of a turn (`overscroll-behavior`), a
 * frame, a map. Only reads.
 */
export function wheelReachesExpression(points: readonly Point[], way: 'up' | 'down'): string {
  return `((points, way) => {
  ${SCROLLING}
  const page = boxOfPage();
  const takes = (node) => (way === 'down' ? doneOf(node) < wayOf(node) - 1 : doneOf(node) > 1) || styleOf(node).overscrollBehaviorY !== 'auto';
  return points.map(({ x, y }) => {
    const hit = hitAt(x, y);
    if (!hit) return page === null;
    if (/^(iframe|frame|object|embed|canvas)$/.test(hit.localName)) return false;
    for (const box of boxesAt(hit)) {
      if (box === page) return true;
      if (takes(box)) return false;
    }
    return page === null;
  });
})(${JSON.stringify(points.map(({ x, y }) => ({ x, y })))}, ${JSON.stringify(way)})`;
}
