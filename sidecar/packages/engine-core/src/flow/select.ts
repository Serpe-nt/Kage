/**
 * What a person sees of a select element's options, and which one the page
 * has after the hand chose (F528).
 */

/** Where the option a step wants is in its list. */
export interface SelectState {
  /** Whether a person could choose the option: not one that is greyed out, by itself or with its group, and not one the list does not show. */
  readonly is: 'offered' | 'disabled' | 'hidden' | 'missing';
  /**
   * How many arrow keys lead to it from the chosen one, up where negative:
   * an open list stops only at what can be chosen in it.
   */
  readonly steps: number;
  /** Whether the list is open on the page (`multiple`, or a `size` above one): the option is pressed there. */
  readonly open: boolean;
  /** The selector of the option itself. */
  readonly option: string;
}

/** How long the page is given to have the choice after the key, in ms: Firefox's list is in another process than its page. */
export const CHOICE_LIMIT_MS = 1_000;

/** How long between two looks at it, in ms. */
export const CHOICE_LOOK_MS = 40;

/** The name in the driver's own world, which no page sees. */
const NAME = 'kageChoice';

/** Whether a select has an option of that value chosen. */
const HAS = `((select, value) => Array.from(select.selectedOptions).some((option) => option.value === value))`;

/**
 * Reads {@link SelectState}, `null` where the selector is no select element's,
 * and hears from then on whether the select got the option: a page may set it
 * back, or take it away, in the same moment.
 */
export function selectExpression(selector: string, value: string): string {
  return `((selector, value) => {
  const select = document.querySelector(selector);
  if (select?.localName !== 'select') return null;
  const options = Array.from(select.options);
  const unseen = (node) => node !== null && node !== select && (getComputedStyle(node).display === 'none' || unseen(node.parentElement));
  const how = (option) => option.matches(':disabled') ? 'disabled' : unseen(option) ? 'hidden' : 'offered';
  const same = options.filter((option) => option.value === value);
  const wanted = same.find((option) => how(option) === 'offered') ?? same[0];
  const open = select.multiple || select.size > 1;
  if (wanted === undefined) return { is: 'missing', steps: 0, open, option: '' };
  const [from, to] = [select.selectedIndex, wanted.index];
  const passed = options.slice(Math.min(from, to) + 1, Math.max(from, to)).filter((option) => how(option) === 'offered');
  let path = '';
  for (let node = wanted; node !== select; node = node.parentElement) {
    path = ' > ' + node.localName + ':nth-child(' + (Array.from(node.parentElement.children).indexOf(node) + 1) + ')' + path;
  }
  globalThis.${NAME}?.stop.abort();
  const heard = { got: false, stop: new AbortController() };
  globalThis.${NAME} = heard;
  for (const type of ['input', 'change']) {
    select.addEventListener(type, () => { heard.got ||= ${HAS}(select, value); }, { capture: true, signal: heard.stop.signal });
  }
  return { is: how(wanted), steps: Math.sign(to - from) * (passed.length + 1), open, option: ':is(' + selector + ')' + path };
})(${JSON.stringify(selector)}, ${JSON.stringify(value)})`;
}

/**
 * The value a select has in place of the one asked for; `null` where it got
 * that one, and where the page is another one meanwhile.
 */
export function choiceExpression(selector: string, value: string): string {
  return `((selector, value) => {
  const heard = globalThis.${NAME};
  const select = document.querySelector(selector);
  if (heard === undefined || heard.got || (select?.localName === 'select' && ${HAS}(select, value))) {
    heard?.stop.abort();
    return null;
  }
  return select?.value ?? '';
})(${JSON.stringify(selector)}, ${JSON.stringify(value)})`;
}
