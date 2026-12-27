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

const STYLES = `
  const top = document.documentElement;
  const styles = new Map();
  const styleOf = (node) => {
    if (!styles.has(node)) styles.set(node, getComputedStyle(node));
    return styles.get(node);
  };
  // What the body says of its overflow is the window's, where the document says nothing.
  const lends = styleOf(top).overflowX === 'visible' && styleOf(top).overflowY === 'visible';
  const around = (node) => node.assignedSlot || node.parentElement || node.getRootNode().host || null;
`;

const SCROLLING = `
  ${STYLES}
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
      node = around(node);
    }
    return boxes;
  };
  // The box the page is read in; null where the document itself scrolls, or nothing does.
  const boxOfPage = () => {
    const flow = styleOf(lends && document.body ? document.body : top).overflowY;
    const whole = (document.scrollingElement || top).scrollHeight;
    if (!/hidden|clip/.test(flow) && whole - innerHeight > ${String(STILL_PX)}) return null;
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
 * page (or the box it is read in), and not something else: another box, a
 * frame, a map. A box that is at its end is one as well: the turns that
 * brought it there were its own, and the browser gives it those that follow
 * within a moment (Chrome and Firefox). Only reads.
 */
export function wheelReachesExpression(points: readonly Point[]): string {
  return `((points) => {
  ${SCROLLING}
  const page = boxOfPage();
  return points.map(({ x, y }) => {
    const hit = hitAt(x, y);
    if (!hit) return page === null;
    if (/^(iframe|frame|object|embed|canvas)$/.test(hit.localName)) return false;
    return (boxesAt(hit)[0] ?? null) === page;
  });
})(${JSON.stringify(points.map(({ x, y }) => ({ x, y })))})`;
}

/**
 * Words of the text a person sees in the window, of a few thousand text nodes
 * at most. What a box around it cuts off (the lines of a list it would have to
 * be scrolled to) is no more to read than what is outside the window (F630).
 * Only reads.
 */
export const READ_WORDS = `(() => {
  if (!document.body) return 0;
  ${STYLES}
  const rooms = new Map();
  // Whose edges cut off what is in it. Those of an inline element, or of one with no box, do not.
  const cuts = (node) => {
    const { display, overflowX, overflowY } = styleOf(node);
    if (node === top || (node === document.body && lends) || /^(inline|contents)$/.test(display)) return false;
    return overflowX !== 'visible' || overflowY !== 'visible';
  };
  // What holds an element: one that is placed is held by the next placed one around it, or by the window.
  const holderOf = (node) => {
    const { position } = styleOf(node);
    if (position === 'fixed') return null;
    let holder = around(node);
    while (position === 'absolute' && holder && styleOf(holder).position === 'static') holder = around(holder);
    return holder;
  };
  // The part of the window in which what is in an element shows.
  const roomOf = (node) => {
    const way = [];
    for (; node && !rooms.has(node); node = holderOf(node)) way.push(node);
    let room = node ? rooms.get(node) : { left: 0, top: 0, right: innerWidth, bottom: innerHeight };
    for (const inner of way.reverse()) {
      if (cuts(inner)) {
        const box = inner.getBoundingClientRect();
        room = {
          left: Math.max(room.left, box.left),
          top: Math.max(room.top, box.top),
          right: Math.min(room.right, box.right),
          bottom: Math.min(room.bottom, box.bottom),
        };
      }
      rooms.set(inner, room);
    }
    return room;
  };
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  let seen = 0;
  let words = 0;
  while (walker.nextNode() && seen < 4000) {
    seen += 1;
    const node = walker.currentNode;
    const text = node.nodeValue.trim();
    const parent = node.parentElement;
    if (text.length < 2 || !parent) continue;
    const rect = parent.getBoundingClientRect();
    if (rect.height === 0 || rect.width === 0) continue;
    if (rect.bottom <= 0 || rect.top >= innerHeight) continue;
    const room = roomOf(node.assignedSlot || parent);
    if (Math.min(rect.right, room.right) <= Math.max(rect.left, room.left)) continue;
    const shown = Math.min(rect.bottom, room.bottom) - Math.max(rect.top, room.top);
    if (shown <= 0) continue;
    // Text that is in the box itself goes on below its edge.
    const height = cuts(parent) ? Math.max(rect.height, parent.scrollHeight) : rect.height;
    words += (text.split(/\\s+/).length * shown) / height;
  }
  return Math.round(words);
})()`;
