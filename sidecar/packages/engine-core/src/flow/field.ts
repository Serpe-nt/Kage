import { PLACE, STATE } from '../behavior/key-counts.js';

/** What a person sees of where their keys go, once they clicked what a `type` names (F529). */
export interface KeysPlace {
  /** Whether a text typed now goes into what was clicked, or into the field the page went to for the click. */
  readonly takes: boolean;
  /** What has the keys, as `input#q`; empty where nothing has. */
  readonly at: string;
  /** Whether it is a date's or a time's field, which takes a text part by part. */
  readonly dated: boolean;
  /**
   * Whether a text is in it that a new one takes the place of; never of a
   * field that takes a text part by part, whose parts are typed over.
   */
  readonly filled: boolean;
}

/** The name in the driver's own world, which no page sees. */
const NAME = 'kageFocus';

/**
 * Notes what has the keys as the button goes down, a moment after the page
 * may have given them away itself (`autofocus`), and hears from then on
 * whether the press took them away from it: a page may give them back to the
 * same field, as one with the focus from the start under words that lie over
 * it. Where no press is heard, in a frame, it is what had them before.
 */
export const NOTE_FOCUS = `(() => {
  globalThis.${NAME}?.stop.abort();
  const { win, at } = ${PLACE}();
  const stop = new AbortController();
  const note = { at, left: false, stop };
  globalThis.${NAME} = note;
  const { signal } = stop;
  let pressed = false;
  const hear = (at) => {
    note.at = at;
    // The window's own loss of the keys leaves the element what it was.
    at?.addEventListener('blur', () => { note.left ||= pressed && ${PLACE}().at !== at; }, { signal });
  };
  hear(at);
  for (const one of new Set([window, win])) {
    one.addEventListener('pointerdown', () => {
      if (pressed) return;
      pressed = true;
      const now = ${PLACE}().at;
      if (now !== note.at) hear(now);
    }, { capture: true, signal });
  }
})()`;

/** Reads {@link KeysPlace}. */
export function keysPlaceExpression(selector: string): string {
  return `((selector) => {
  const element = document.querySelector(selector);
  const { win, at } = ${PLACE}();
  if (!at) return { takes: false, at: '', dated: false, filled: false };
  const up = (node) => node.parentNode ?? node.host ?? node.defaultView?.frameElement ?? null;
  const within = (node) => node !== null && (node === element || within(up(node)));
  const before = globalThis.${NAME};
  const idle = at.localName === 'body' || at.localName === 'html';
  // A line of an editor: the click puts the caret there, and the editor has the keys, maybe since before it (F672).
  const line = element?.isContentEditable === true && at.isContentEditable === true && at.contains(element) &&
    element.closest('button, input, select, textarea') === null;
  const own = element !== null && (within(at) || line || (element.closest('label')?.control ?? null) === at);
  // A click on what only looks like a field may have brought the field itself.
  const brought = before !== undefined && (before.at !== at || before.left) && !idle;
  const refuses =
    at.matches(':disabled') ||
    (['input', 'textarea'].includes(at.localName) && at.readOnly) ||
    (at.localName === 'input' && /^(button|checkbox|radio|file|submit|reset|image|color|range|hidden)$/.test(at.type)) ||
    (['a', 'area', 'button', 'summary'].includes(at.localName) && at.isContentEditable !== true);
  const id = typeof at.id === 'string' && /^[\\w-]{1,60}$/.test(at.id) ? '#' + at.id : '';
  return {
    takes: (own || brought) && !refuses,
    at: idle ? '' : at.localName.slice(0, 40) + id,
    dated: at.localName === 'input' && /^(date|time|datetime-local)$/.test(at.type),
    filled:
      !(at.localName === 'input' && /^(date|time|datetime-local|month|week)$/.test(at.type)) &&
      (${STATE}(win, at)?.text ?? '') !== '',
  };
})(${JSON.stringify(selector)})`;
}

/**
 * Whether all that is in the field with the keys is selected, so that the
 * next letter takes its place. `true` where the field does not say (an
 * address's and a number's), and in an editor, which selects its own way.
 */
export const READ_ALL_SELECTED = `(() => {
  const { win, at } = ${PLACE}();
  if (!['input', 'textarea'].includes(at?.localName)) return true;
  const { text, from, to } = ${STATE}(win, at);
  return from === null || (from === 0 && to === text.length);
})()`;

/**
 * Whether the date's or time's field with the focus holds what was typed: a
 * browser leaves its value empty while a part is missing, and the digits
 * are another date where they went into other parts (F544). Of the text only
 * its digits are asked about, and only yes or no comes back. An empty text
 * is held by an empty field.
 */
export function dateTakenExpression(text: string): string {
  const digits = text.replace(/\D/g, '');
  return `((digits, plain, none) => {
  const { at } = ${PLACE}();
  if (at?.localName !== 'input' || !/^(date|time|datetime-local)$/.test(at.type)) return true;
  if (none || at.value === '') return none && at.value === '';
  const has = at.value.replace(/\\D/g, '');
  const sorted = (some) => Array.from(some).sort().join('');
  if (at.type === 'date') return digits.length !== 8 || sorted(has) === sorted(digits);
  return at.type !== 'time' || !plain || digits.length !== 4 || has.slice(0, 4) === digits;
})(${JSON.stringify(digits)}, ${String(!/\p{L}/u.test(text))}, ${String(text === '')})`;
}

/**
 * Whether a window of a field's own is open that takes the keys and lies over
 * the page: Chrome's for a colour or a date. A field for a file counts as open
 * there too, whose window is no part of the page.
 */
export const READ_PICKER = `(() => {
  const open = 'input:open:not([type="file" i])';
  try {
    return document.querySelector(open) !== null || ${PLACE}().at?.matches(open) === true;
  } catch {
    return false;
  }
})()`;
