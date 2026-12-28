import type { Box, Point } from './device.js';

/**
 * What a person sees of an element (F526, F527): where it shows, and whether
 * a press there is for it. A box alone says neither: an element has one too
 * where a bar lies over it, where the list it is in is scrolled past it, and
 * beside the window.
 */

/** A turn of the wheel that moves an element within the window. */
export interface Turn {
  /** The box the wheel has to be turned over, as far as it shows; `null` for the page itself. */
  readonly over: Box | null;
  readonly way: 'up' | 'down';
  /** How far, in pixels, for the element to come to the middle of what scrolls. */
  readonly by: number;
  /** What takes the wheel for itself in the box, as a list in it does; absent where nothing does. */
  readonly inner?: {
    /** Points of the window where the wheel is for the box all the same. */
    readonly clear: readonly Point[];
    /** How far all that takes it can still be turned this way, in pixels. */
    readonly left: number;
  };
}

/** An element as a person sees it at one moment. */
export interface ElementLook {
  /**
   * Where the page has to show for the element to be seen: the element
   * itself (of an element of several boxes the one that shows most), or the
   * box around it that hides it. `null` for an element nothing is drawn of.
   */
  readonly box: Box | null;
  /** Where the element itself is, from the top of the window: another place once something moved it. */
  readonly y: number;
  /** The part of the element that neither the window nor a box around it cuts off; `null` where none shows. */
  readonly shown: Box | null;
  /** Whether it is drawn there (`visibility`). */
  readonly visible: boolean;
  /** Whether it is a control that takes no press now, or is in one, or is the label of one (`disabled`; F545). */
  readonly disabled: boolean;
  /**
   * Whether it is a link or a button that no press reaches: the browser
   * passes it on (`pointer-events: none`) to what lies behind, and that is
   * nothing to press. Absent where one does, and for a field: what is around
   * it may give it the focus, and who types looks whether it has it.
   */
  readonly unpressed?: boolean;
  /**
   * Where a hand that is to type clicks, where that is not anywhere on the
   * element: the first part of a date's or a time's field, as day or hour
   * (F544), and the field in what is only the frame of one (F529).
   */
  readonly first: Box | null;
  /** What brings it into the box around it that hides it; `null` where none does, or nothing would. */
  readonly inward: Turn | null;
  /** The side of the window, or of a box around it, that it lies beyond. */
  readonly beside: 'left' | 'right' | null;
  /** Whether a press in each part of `shown` is for the element: {@link PARTS} rows of as many; empty without `shown`. */
  readonly takes: readonly boolean[];
  /** What takes the press in its place, as `div#banner`; `null` where nothing does. */
  readonly cover: string | null;
  /** What brings it out from under a bar that stays where it is as the page scrolls. */
  readonly outward: Turn | null;
  /** Whether a press at the point asked about is for the element. */
  readonly on: boolean;
  /**
   * Whether what takes the press at that point is only drawn over the element
   * by the card it is in, as a tint or what comes with the pointer: who
   * presses nothing there points at the element all the same (F669).
   */
  readonly through: boolean;
  /**
   * Whether the page knows of the pointer at that point: over the element,
   * or over what lies there. It does not where something of the browser's
   * own lies over the page and takes the pointer (F636, F637). What the
   * pointer was over when that came, the page goes on believing.
   */
  readonly felt: boolean;
  /**
   * The menu the element is in, where that opened beside what the pointer
   * rests on and the element is not level with it (F699): the way there goes
   * along what opened it first, and up or down in the menu then. Absent otherwise.
   */
  readonly menu?: {
    /** The menu, as far as it shows. */
    readonly box: Box;
    /** The part of it that is level with what opened it. */
    readonly level: Box;
  };
  /** How many keys the page was given so far; `null` where they go to a frame in it, which counts for itself. */
  readonly keys: number | null;
}

/** The name of what hears a press, in the driver's own world, which no page sees. */
const PRESS = 'kagePress';

/** Into how many rows, and columns, the part of an element that shows is looked at. */
export const PARTS = 7;

/** The part of {@link ElementLook.takes} a point of the window lies in. */
export function partOf(shown: Box, at: Point): number {
  const nth = (offset: number, size: number) =>
    Math.max(0, Math.min(PARTS - 1, Math.floor((offset / size) * PARTS)));
  return nth(at.y - shown.y, shown.height) * PARTS + nth(at.x - shown.x, shown.width);
}

/** Where one part of {@link ElementLook.takes} is. */
export function boxOfPart(shown: Box, part: number): Box {
  const [width, height] = [shown.width / PARTS, shown.height / PARTS];
  return {
    x: shown.x + (part % PARTS) * width,
    y: shown.y + Math.floor(part / PARTS) * height,
    width,
    height,
  };
}

/** The parts of an element from its middle outwards. */
export const PARTS_FROM_MIDDLE: readonly number[] = (() => {
  const middle = (PARTS - 1) / 2;
  const away = (part: number) =>
    Math.hypot((part % PARTS) - middle, Math.floor(part / PARTS) - middle);
  return Array.from({ length: PARTS * PARTS }, (_, part) => part).sort((a, b) => away(a) - away(b));
})();

/** What a person can press: a press on any part of one is for the whole of it. */
const OPERABLE = [
  'a[href]',
  'button',
  'input',
  'select',
  'textarea',
  'label',
  'summary',
  '[contenteditable=""]',
  '[contenteditable="true"]',
  ...['button', 'link', 'checkbox', 'radio', 'switch', 'tab', 'option'].map(
    (role) => `[role="${role}"]`,
  ),
  ...['menuitem', 'menuitemcheckbox', 'menuitemradio'].map((role) => `[role="${role}"]`),
].join(', ');

/**
 * Reads an {@link ElementLook} of the first element a CSS selector matches;
 * `null` where none does. Only reads, in the world the page cannot see into.
 * With a point it hears there, too, where the element is as the button goes
 * down and as it comes up, for {@link pressExpression} to say.
 *
 * A press is for the element where the browser gives it to the element or to
 * something inside it. It is, too, where a person who presses what they see
 * does the same thing by it:
 *
 * - on another part of the button, the link or the label the element is in,
 *   or on the label of a field that lies over it;
 * - on a link, a button or a field nobody sees, laid over the element to
 *   take its presses (a card whose link covers it, a chooser of files over
 *   its button);
 * - through an element that takes no presses (`pointer-events`), or between
 *   the lines of a drawing; a link or a button that takes none is
 *   {@link ElementLook.unpressed} where nothing behind it is to be pressed;
 * - on what is drawn within the element's own box (the words in an empty
 *   field), or on another part of what shows a hand as a whole;
 * - inside a component that lets nobody look into it.
 *
 * Anything else lies over the element. Who only points at it, and presses
 * nothing, points at it through what its own card draws over it, too: the box
 * around both that is hardly larger than the element, and no list of several.
 *
 * @param at a point of the window to say of whether a press there is for the element.
 */
export function lookExpression(selector: string, at: Point | null): string {
  return `((selector, at, parts, order, operable) => {
  const element = document.querySelector(selector);
  if (!element) return null;
  const top = document.documentElement;
  const styleOf = (node) => getComputedStyle(node);
  // The next one out, as the page is drawn: through slots and shadow roots.
  const up = (node) => node.assignedSlot || node.parentElement || node.getRootNode().host || null;
  const within = (around, inner) => {
    for (let node = inner; node; node = up(node)) if (node === around) return true;
    return false;
  };
  const boxOf = ({ left, top, right, bottom }) => ({ x: left, y: top, width: right - left, height: bottom - top });
  const middle = ({ top, bottom }) => (top + bottom) / 2;

  const hitAt = (x, y) => {
    let hit = document.elementFromPoint(x, y);
    for (let depth = 0; hit && hit.shadowRoot && depth < 16; depth += 1) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    return hit;
  };

  // --- where it shows ---
  const page = document.scrollingElement;
  const view = {
    left: 0,
    top: 0,
    right: Math.min(innerWidth, (page && page.clientWidth) || innerWidth),
    bottom: Math.min(innerHeight, (page && page.clientHeight) || innerHeight),
    x: true,
    y: true,
  };
  const cut = (rect, clip) => ({
    left: clip.x ? Math.max(rect.left, clip.left) : rect.left,
    top: clip.y ? Math.max(rect.top, clip.top) : rect.top,
    right: clip.x ? Math.min(rect.right, clip.right) : rect.right,
    bottom: clip.y ? Math.min(rect.bottom, clip.bottom) : rect.bottom,
  });
  // Shown over the whole page: no box around it cuts it off.
  const lifted = (node) => { try { return node.matches(':modal, :popover-open'); } catch { return false; } };
  // Whether a box holds what is placed by the window otherwise.
  const holdsFixed = (style) => style.transform !== 'none' || style.translate !== 'none' || style.rotate !== 'none'
    || style.scale !== 'none' || style.perspective !== 'none' || style.filter !== 'none'
    || (style.backdropFilter ?? 'none') !== 'none' || /paint|layout|strict|content/.test(style.contain)
    || /transform|perspective|filter/.test(style.willChange);
  // One that begins at its end counts backwards from there.
  const doneOf = (node, style) => node.scrollTop < 0 || style.flexDirection === 'column-reverse' ? node.scrollHeight - node.clientHeight + node.scrollTop : node.scrollTop;
  // The boxes around the element that cut it off, from the inside out.
  const clips = [];
  let position = styleOf(element).position;
  let fixed = lifted(element);
  for (let node = up(element), free = fixed; node && node !== top && !free; node = up(node)) {
    const style = styleOf(node);
    free = lifted(node);
    if ((position === 'fixed' && !holdsFixed(style)) || (position === 'absolute' && style.position === 'static' && !holdsFixed(style))) continue;
    position = style.position;
    if (style.display === 'inline' || style.display === 'contents') continue;
    // What the body says of its overflow is the window's.
    if (node === document.body && styleOf(top).overflowX === 'visible' && styleOf(top).overflowY === 'visible') continue;
    const painted = /paint|strict|content/.test(style.contain);
    const [x, y] = [painted || style.overflowX !== 'visible', painted || style.overflowY !== 'visible'];
    if (!x && !y) continue;
    const rect = node.getBoundingClientRect();
    const [across, along] = [node.offsetWidth ? rect.width / node.offsetWidth : 1, node.offsetHeight ? rect.height / node.offsetHeight : 1];
    const left = rect.left + node.clientLeft * across;
    const above = rect.top + node.clientTop * along;
    const scrolls = /auto|scroll/.test(style.overflowY);
    const way = node.scrollHeight - node.clientHeight;
    const done = doneOf(node, style);
    clips.push({
      node, left, top: above, right: left + node.clientWidth * across, bottom: above + node.clientHeight * along, x, y,
      up: scrolls && done > 1,
      down: scrolls && done < way - 1,
    });
  }
  fixed ||= position === 'fixed';
  const rects = Array.from(element.getClientRects()).slice(0, 200).filter((rect) => rect.width > 0 && rect.height > 0);
  const style = styleOf(element);
  const control = element.closest('button, input, select, textarea, label');
  // A link in a label is pressed for itself, whatever the label's field is (F670).
  const link = element.closest('a[href], summary');
  const labelled = link && control?.contains(link) ? null : control?.control;
  const disabled = [element, control, labelled].some((node) => node?.matches(':disabled') === true);
  const look = { box: null, y: 0, shown: null, visible: style.visibility === 'visible', disabled, first: null, inward: null, beside: null, takes: [], cover: null, outward: null, on: false, through: false, felt: false, keys: null };
  let focused = document.activeElement;
  while (focused?.shadowRoot?.activeElement) focused = focused.shadowRoot.activeElement;
  if (!/^(iframe|frame|object|embed)$/.test(focused?.localName)) look.keys = performance.eventCounts?.get('keydown') ?? 0;
  if (rects.length === 0) return look;
  const shownOf = (rect) => cut(clips.reduce(cut, rect), view);
  const size = (rect) => Math.max(0, rect.right - rect.left) * Math.max(0, rect.bottom - rect.top);
  const rect = rects.reduce((best, each) => {
    const more = size(shownOf(each)) - size(shownOf(best));
    return more > 0 || (more === 0 && size(each) > size(best)) ? each : best;
  });
  look.y = rect.top;
  look.box = boxOf(rect);

  // --- what brings it into sight ---
  // Which way a box has to scroll for a place to come into it; '' where it is in it as far as it can be.
  const hides = (clip, place) => {
    if (!clip.y || (place.top >= clip.top - 1 && place.bottom <= clip.bottom + 1)) return '';
    const edge = Math.min(12, (clip.bottom - clip.top) / 4);
    const at = middle(place);
    if (at < clip.top + edge) return clip.up || at < clip.top ? 'up' : '';
    return at > clip.bottom - edge && (clip.down || at > clip.bottom) ? 'down' : '';
  };
  let place = rect;
  let hidden = false;
  for (const [nth, clip] of clips.entries()) {
    const way = hides(clip, place);
    if (way === '') continue;
    // No wheel brings its middle into this box, and a person sees a good part of it there: that is it (F671).
    const strip = cut(place, clip);
    if (!clip[way] && strip.right > strip.left && strip.bottom - strip.top >= Math.min(24, (place.bottom - place.top) / 2)) {
      place = strip;
      continue;
    }
    hidden = true;
    const seen = cut(clips.slice(nth + 1).reduce(cut, clip), view);
    const inSight = seen.right - seen.left > 8 && seen.bottom - seen.top >= Math.min(48, (clip.bottom - clip.top) * 0.6) && seen.bottom > seen.top;
    if (inSight) {
      look.box = boxOf(seen);
      if (!clip[way]) return look;
      look.inward = { over: boxOf(seen), way, by: Math.abs(middle(place) - middle(clip)) };
      const taking = new Map();
      const clear = [];
      for (const part of order) {
        const x = seen.left + ((part % parts) + 0.5) * (seen.right - seen.left) / parts;
        const y = seen.top + (Math.floor(part / parts) + 0.5) * (seen.bottom - seen.top) / parts;
        const hit = hitAt(x, y);
        if (!hit || !within(clip.node, hit) || /^(iframe|frame|object|embed|canvas)$/.test(hit.localName)) continue;
        let node = hit;
        for (; node !== clip.node; node = up(node)) {
          const room = node.scrollHeight - node.clientHeight;
          if (room <= 1) continue;
          const own = styleOf(node);
          if (!/auto|scroll/.test(own.overflowY)) continue;
          const turned = doneOf(node, own);
          taking.set(node, Math.max(0, way === 'up' ? turned : room - turned));
          break;
        }
        if (node === clip.node) clear.push({ x, y });
      }
      if (taking.size > 0) look.inward.inner = { clear, left: [...taking.values()].reduce((all, one) => all + one, 0) };
      return look;
    }
    // The box itself is out of sight: that first.
    place = clip;
  }
  look.box = boxOf(place);
  if (hidden) return look;
  const seen = shownOf(rect);
  if (seen.bottom <= seen.top) return look;
  // Beside the window a strip shows at most: an element shows by half of itself, or by enough to point at.
  if (seen.right - seen.left < Math.min(24, rect.width / 2)) {
    const whole = [...clips, view].find((clip) => clip.x && (rect.right < clip.left + 24 || rect.left > clip.right - 24)) || view;
    look.beside = rect.left + rect.right < whole.left + whole.right ? 'left' : 'right';
    return look;
  }
  look.shown = boxOf(seen);
  const writes = 'textarea, [contenteditable]:not([contenteditable="false"]), input:not([type=hidden], [type=checkbox], [type=radio], [type=button], [type=submit], [type=reset], [type=image], [type=file], [type=color], [type=range])';
  const frames = control === null && !element.isContentEditable;
  const field = !frames ? element : Array.from(element.querySelectorAll(writes)).slice(0, 50).find((one) => {
    const part = cut(shownOf(one.getBoundingClientRect()), seen);
    return part.right - part.left > 8 && part.bottom - part.top > 8 && getComputedStyle(one).visibility === 'visible';
  }) ?? element;
  const [lies, dress] = field === element ? [rect, style] : [field.getBoundingClientRect(), getComputedStyle(field)];
  const part = field === element ? seen : cut(shownOf(lies), seen);
  if (field !== element) look.first = boxOf(part);
  if (field.localName === 'input' && /^(date|time|datetime-local)$/.test(field.type) && dress.direction === 'ltr' && /^(start|left)$|auto$/.test(dress.textAlign)) {
    // Two digits, which every language's first part has at the least.
    const left = Math.max(part.left, lies.left + parseFloat(dress.borderLeftWidth) + parseFloat(dress.paddingLeft));
    const width = Math.min(part.right - left, 1.1 * parseFloat(dress.fontSize));
    if (width > 4) look.first = { ...boxOf(part), x: left, width };
  }

  // --- what takes a press there ---
  // --- the menu it is in ---
  // The boxes around it, from the inside out, up to what the pointer is on, which a menu that opened
  // by it touches. One may lie elsewhere in the document than what opened it, which names it then.
  const hovered = (node) => node.matches(':is(:hover)');
  const around = [];
  let opener = null;
  let byName = false;
  for (let node = element; node && node !== document.body && node !== top && !opener; node = up(node)) {
    if (hovered(node)) { opener = node; break; }
    around.push(node);
    if (node.id) opener = document.querySelector('[aria-controls~="' + CSS.escape(node.id) + '"]:is([aria-expanded="true"], [aria-haspopup]:not([aria-haspopup="false"])):is(:hover)');
    byName = opener !== null;
  }
  if (opener && around.length > 0) {
    const from = opener.getBoundingClientRect();
    for (const node of around.slice(1).reverse()) {
      const whole = node.getBoundingClientRect();
      const box = cut(whole, view);
      const level = { ...box, top: Math.max(box.top, from.top), bottom: Math.min(box.bottom, from.bottom) };
      const shared = Math.min(whole.right, from.right) - Math.max(whole.left, from.left);
      const beside = shared < Math.min(whole.right - whole.left, from.right - from.left) / 2 && (byName || shared >= -4);
      const apart = seen.top >= from.bottom - 1 || seen.bottom <= from.top + 1;
      if (!beside || !apart || level.bottom - level.top < 4 || seen.left < box.left - 1 || seen.right > box.right + 1) continue;
      // Nothing else lies there: a hand on it is on the menu.
      const there = hitAt((seen.left + seen.right) / 2, middle(level));
      if (!there || !within(node, there)) continue;
      look.menu = { box: boxOf(box), level: boxOf(level) };
      break;
    }
  }
  const ownerOf = (inner) => {
    for (let node = inner; node; node = up(node)) if (node.matches(operable)) return node;
    return null;
  };
  const holds = (box, x, y, room) => x >= box.left - room && x <= box.right + room && y >= box.top - room && y <= box.bottom + room;
  const bare = ({ backgroundColor: color, backgroundImage }) => backgroundImage === 'none' && (color === 'transparent' || /^rgba\\(.*, 0\\)$|\\/ 0\\)$/.test(color));
  // Whether anything of what takes the press is to be seen at the point.
  const drawn = (hit, owner, x, y) => {
    const chain = [];
    for (let node = hit; node; node = up(node)) {
      chain.push(styleOf(node));
      if (node === owner) break;
    }
    if (chain.some(({ opacity }) => Number(opacity) === 0)) return false;
    if (!chain.every(bare) || hit.namespaceURI === 'http://www.w3.org/2000/svg') return true;
    if (/^(img|svg|video|canvas|iframe|object|embed|input|select|textarea)$/.test(hit.localName)) return true;
    if (['::before', '::after'].some((part) => { const own = getComputedStyle(hit, part); return own.content !== 'none' && !bare(own); })) return true;
    return Array.from(hit.childNodes).some((node) => {
      if (node.nodeType !== 3 || node.data.trim() === '') return false;
      const range = document.createRange();
      range.selectNodeContents(node);
      return Array.from(range.getClientRects()).some((line) => holds(line, x, y, 2));
    });
  };
  const own = ownerOf(element);
  const drawing = element.ownerSVGElement ? (() => { let node = element; while (node.ownerSVGElement) node = node.ownerSVGElement; return node; })() : null;
  // The innermost that holds both the element and what was hit, but for the page as a whole.
  const commonOf = (hit) => {
    for (let node = up(element); node && node !== document.body && node !== top; node = up(node)) if (within(node, hit)) return node;
    return null;
  };
  const stays = (hit, common) => {
    for (let node = hit; node && node !== common; node = up(node)) if (/fixed|sticky/.test(styleOf(node).position)) return true;
    return false;
  };
  // Whether a press goes past a link or a button to what is no such thing. A page that acts there shows a hand.
  const pressed = 'a, button, summary, [role="button"], [role="link"], input:is([type="button"], [type="submit"], [type="reset"], [type="image"])';
  const past = own !== null && own.matches(pressed) && styleOf(own).pointerEvents === 'none';
  let lost = false;
  const isFor = (hit, x, y) => {
    lost = false;
    if (!hit) return false;
    if (within(element, hit)) return true;
    // The list around an option is its scroll bar there, or another option's place.
    if (/^opt(ion|group)$/.test(element.localName)) return false;
    const owner = ownerOf(hit);
    if (owner && own && (owner === own || owner.control === own || own.control === owner)) return true;
    const common = commonOf(hit);
    if (owner && !drawn(hit, owner, x, y) && !stays(hit, common)) return true;
    const around = within(hit, element);
    if (drawing && (around || within(drawing, hit))) return true;
    if (around && hit.localName.includes('-') && !hit.shadowRoot) return true;
    if (style.pointerEvents === 'none' && (around || common === up(element))) {
      lost = past && !owner && styleOf(hit).cursor !== 'pointer';
      return true;
    }
    if (!common || (owner && owner !== own)) return false;
    if ([element, hit, common].every((node) => styleOf(node).cursor === 'pointer')) return true;
    const over = hit.getBoundingClientRect();
    return !around && holds(rect, over.left, over.top, 2) && holds(rect, over.right, over.bottom, 2) && !stays(hit, common);
  };
  // Whether it is seen through what takes a press there: something that lies wholly in the card both are in.
  const seenThrough = (hit) => {
    const card = hit && style.visibility === 'visible' ? commonOf(hit) : null;
    if (!card || stays(hit, card)) return false;
    const whole = card.getBoundingClientRect();
    const lid = hit.getBoundingClientRect();
    if (!holds(whole, lid.left, lid.top, 2) || !holds(whole, lid.right, lid.bottom, 2)) return false;
    if (hit === card && !['::before', '::after'].some((part) => !/^(none|normal)$/.test(getComputedStyle(hit, part).content))) return false;
    // One that fills the window is the page, and one three times as large a list or a section.
    const page = whole.right - whole.left >= view.right * 0.9 && whole.bottom - whole.top >= view.bottom * 0.9;
    return !page && size(whole) <= 3 * size(rect);
  };
  const [wide, high] = [seen.right - seen.left, seen.bottom - seen.top];
  let covering = null;
  let reached = false;
  const takes = [];
  for (const part of order) {
    const x = seen.left + ((part % parts) + 0.5) * wide / parts;
    const y = seen.top + (Math.floor(part / parts) + 0.5) * high / parts;
    const hit = hitAt(x, y);
    takes[part] = isFor(hit, x, y);
    if (!takes[part]) covering ||= hit;
    else reached ||= !lost;
  }
  look.takes = takes;
  if (past && !reached && takes.includes(true)) look.unpressed = true;
  if (at !== null) {
    const hit = hitAt(at.x, at.y);
    const inside = rects.some((each) => holds(each, at.x, at.y, 1));
    look.on = isFor(hit, at.x, at.y) && (within(element, hit) || inside);
    look.through = !look.on && inside && seenThrough(hit);
    // On a page without a doctype a ':hover' that stands alone is of links only (F684).
    globalThis.${PRESS}?.end(false);
    // Whether the button went down on the element, null while the page heard of no press; and
    // whether a frame lies there: a press in one is told to the page in it alone.
    const press = { down: null, framed: hit?.matches('iframe, frame, object, embed') === true };
    const stop = new AbortController();
    press.told = new Promise((tell) => { press.end = (slid) => { stop.abort(); tell(slid); }; });
    globalThis.${PRESS} = press;
    // Whether a press is on the element as it is now; null where it has no place on the page.
    const isOn = (event) => {
      const now = document.querySelector(selector);
      const places = Array.from(now?.getClientRects() ?? []).filter((each) => each.width > 0 && each.height > 0);
      return places.length === 0 ? null : event.composedPath().includes(now) || places.some((each) => holds(each, event.clientX, event.clientY, 1));
    };
    const hear = { capture: true, signal: stop.signal };
    addEventListener('mousedown', (event) => { if (event.isTrusted) press.down = isOn(event) === true; }, hear);
    addEventListener('mouseup', (event) => { if (event.isTrusted) press.end(press.down === true && isOn(event) === false); }, hear);
    look.felt = [element, hit].some((node) => node?.matches(':is(:hover)') === true);
  }
  if (!covering) return look;
  const common = commonOf(covering);
  let named = covering;
  for (let node = covering; node && node !== common && node !== document.body && node !== top; node = up(node)) {
    if (typeof node.id === 'string' && /^[\\w-]{1,60}$/.test(node.id)) { named = node; break; }
  }
  const id = typeof named.id === 'string' && /^[\\w-]{1,60}$/.test(named.id) ? '#' + named.id : '';
  look.cover = named.localName.slice(0, 40) + id;
  if (takes.includes(true) || !stays(covering, common)) return look;

  // --- what brings it out from under a bar ---
  const whole = Math.max(0, (page || top).scrollHeight - innerHeight);
  const held = [top, document.body].some((node) => node && /hidden|clip/.test(styleOf(node).overflowY));
  const scrollers = [
    ...clips.filter(({ up, down }) => up || down),
    ...(fixed || held ? [] : [{ ...view, page: true, up: scrollY > 1, down: scrollY < whole - 1 }]),
  ];
  for (const clip of scrollers) {
    const way = middle(seen) < middle(clip) ? 'up' : 'down';
    const by = Math.abs(middle(seen) - middle(clip));
    const there = hitAt((seen.left + seen.right) / 2, middle(cut(clip, view)));
    // What lies there too is no bar: a dialog, a veil.
    if (!clip[way] || by < 8 || !there || stays(there, commonOf(there))) continue;
    look.outward = { over: clip.page ? null : boxOf(cut(clip, view)), way, by };
    break;
  }
  return look;
})(${JSON.stringify(selector)}, ${at === null ? 'null' : JSON.stringify({ x: at.x, y: at.y })}, ${String(PARTS)}, ${JSON.stringify(PARTS_FROM_MIDDLE)}, ${JSON.stringify(OPERABLE)})`;
}

/** What is asked about the press that the last look at a point listens for. */
export type PressAsk = 'hear' | 'heard' | 'here' | 'end';

/**
 * Asks about that press, in the same world.
 *
 * - `hear`: whether the element slid away under the button, so that nothing
 *   was clicked (F700). The answer comes as the button comes up; asked before
 *   it goes down, it is said before the page can be on its way to another
 *   (F736). `null` where no look listens.
 * - `heard`: whether the button went down on the element; `null` where the
 *   page heard of no press yet. Where a frame was given it that wait ends.
 * - `here`: whether this is still the document that was pressed.
 * - `end`: ends the wait anyhow.
 */
export const pressExpression = (ask: PressAsk): string => `((ask) => {
  const press = globalThis.${PRESS};
  if (ask === 'hear') return press?.told ?? null;
  if (ask === 'here') return press !== undefined;
  const down = press?.down ?? null;
  if (ask === 'end' || (down === null && press?.framed)) press?.end(false);
  return down;
})(${JSON.stringify(ask)})`;
