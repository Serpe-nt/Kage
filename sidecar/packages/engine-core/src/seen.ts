/**
 * Statements that define `boxes(element)`: the boxes of an element a reader
 * can see, in pixels of the viewport, and none for an element nobody sees.
 *
 * A reader sees an element that is rendered (not `display: none`, not
 * `visibility: hidden`, not fully transparent, nor inside anything that
 * is), has a box that is not empty, and whose box lies on the canvas of
 * the document: not wholly left of or above its origin, and not beyond
 * what can be scrolled to. The browser's own `checkVisibility` answers the
 * first part where it takes the options for opacity and visibility; it is
 * asked which names it reads, because they were renamed once. Elsewhere the
 * computed styles of the element and its ancestors answer. An inline anchor
 * around a block has no box of its own and still one a reader sees, so
 * every client rectangle counts.
 *
 * A style sheet decides most of this, so only the browser knows; and all of
 * it is read, nothing is changed, in a world the page cannot look into.
 */
export const SEEN = `
  const root = document.documentElement;
  const scroller = document.scrollingElement || root;
  const wide = Math.max(scroller.scrollWidth, root.clientWidth);
  const tall = Math.max(scroller.scrollHeight, root.clientHeight);
  // A document written from the right overflows to the left of its origin.
  const leftward = getComputedStyle(document.body || root).direction === 'rtl';
  const leftEdge = leftward ? root.clientWidth - wide : 0;
  const rightEdge = leftward ? root.clientWidth : wide;
  const read = [];
  const probe = {};
  for (const name of ['opacityProperty', 'visibilityProperty', 'checkOpacity', 'checkVisibilityCSS']) {
    Object.defineProperty(probe, name, { enumerable: true, get: () => { read.push(name); return true; } });
  }
  let asks = typeof root.checkVisibility === 'function';
  if (asks) {
    try { root.checkVisibility(probe); } catch (error) { asks = false; }
  }
  const checks = {};
  for (const name of read) checks[name] = true;
  const whole = asks
    && (read.includes('opacityProperty') || read.includes('checkOpacity'))
    && (read.includes('visibilityProperty') || read.includes('checkVisibilityCSS'));
  const styled = (element) => {
    if (getComputedStyle(element).visibility !== 'visible') return false;
    for (let node = element; node && node.nodeType === 1; node = node.parentElement) {
      const style = getComputedStyle(node);
      if (style.display === 'none' || Number(style.opacity) === 0) return false;
      if (node !== element && style.contentVisibility === 'hidden') return false;
    }
    return true;
  };
  const rendered = (element) => (whole ? element.checkVisibility(checks) : styled(element));
  const onCanvas = (rect) => rect.width > 0 && rect.height > 0
    && rect.right + scrollX > leftEdge && rect.left + scrollX < rightEdge
    && rect.bottom + scrollY > 0 && rect.top + scrollY < tall;
  const boxes = (element) => (rendered(element) ? Array.from(element.getClientRects()).filter(onCanvas) : []);
`;
