import { PLACE } from '../behavior/key-counts.js';

/** What a person sees of where their keys go, once they clicked what a `type` names (F529). */
export interface KeysPlace {
  /** Whether a text typed now goes into what was clicked, or into the field the page went to for the click. */
  readonly takes: boolean;
  /** What has the keys, as `input#q`; empty where nothing has. */
  readonly at: string;
  /** Whether it is a date's or a time's field, which takes a text part by part. */
  readonly dated: boolean;
}

/** The name in the driver's own world, which no page sees. */
const NAME = 'kageFocus';

/**
 * Notes what has the keys before the click, and hears from then on whether
 * the press took them away from it: a page may give them back to the same
 * field, as one with the focus from the start under words that lie over it.
 */
export const NOTE_FOCUS = `(() => {
  globalThis.${NAME}?.stop.abort();
  const { win, at } = ${PLACE}();
  const stop = new AbortController();
  const note = { at, left: false, stop };
  globalThis.${NAME} = note;
  const { signal } = stop;
  let pressed = false;
  for (const one of new Set([window, win])) {
    one.addEventListener('pointerdown', () => { pressed = true; }, { capture: true, signal });
  }
  // The window's own loss of the keys leaves the element what it was.
  at?.addEventListener('blur', () => { note.left ||= pressed && ${PLACE}().at !== at; }, { signal });
})()`;

/** Reads {@link KeysPlace}. */
export function keysPlaceExpression(selector: string): string {
  return `((selector) => {
  const element = document.querySelector(selector);
  const { at } = ${PLACE}();
  if (!at) return { takes: false, at: '', dated: false };
  const up = (node) => node.parentNode ?? node.host ?? node.defaultView?.frameElement ?? null;
  const within = (node) => node !== null && (node === element || within(up(node)));
  const before = globalThis.${NAME};
  const idle = at.localName === 'body' || at.localName === 'html';
  const own = element !== null && (within(at) || (element.closest('label')?.control ?? null) === at);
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
  };
})(${JSON.stringify(selector)})`;
}

/**
 * Whether the date's or time's field with the focus holds what was typed: a
 * browser leaves its value empty while a part is missing, and the digits
 * are another date where they went into other parts (F544). Of the text only
 * its digits are asked about, and only yes or no comes back.
 */
export function dateTakenExpression(text: string): string {
  const digits = text.replace(/\D/g, '');
  return `((digits, plain) => {
  const { at } = ${PLACE}();
  if (at?.localName !== 'input' || !/^(date|time|datetime-local)$/.test(at.type)) return true;
  if (at.value === '') return false;
  const has = at.value.replace(/\\D/g, '');
  const sorted = (some) => Array.from(some).sort().join('');
  if (at.type === 'date') return digits.length !== 8 || sorted(has) === sorted(digits);
  return at.type !== 'time' || !plain || digits.length !== 4 || has.slice(0, 4) === digits;
})(${JSON.stringify(digits)}, ${String(!/\p{L}/u.test(text))})`;
}

/**
 * Whether a window of a field's own is open that takes the keys and lies over
 * the page: Chrome's for a colour or a date.
 */
export const READ_PICKER = `(() => {
  try {
    return document.querySelector('input:open') !== null || ${PLACE}().at?.matches('input:open') === true;
  } catch {
    return false;
  }
})()`;
