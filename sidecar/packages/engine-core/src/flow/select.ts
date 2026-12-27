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
  /** What the list offers, where the option is more than {@link NEAR_OPTIONS} keys away (F698). */
  readonly list?: OptionList;
  /** Whether the list is open on the page (`multiple`, or a `size` above one): the option is pressed there. */
  readonly open: boolean;
  /** The selector of the option itself. */
  readonly option: string;
}

/** The options of a long list, by the words a person sees. */
export interface OptionList {
  /** Those the list stops at, in order. */
  readonly offered: readonly string[];
  /** Which of them the step wants. */
  readonly wanted: number;
  /** The others: greyed out, or not shown. */
  readonly others: readonly string[];
}

/** How the hand comes to an option of an open list. */
export interface OptionWay {
  /** The keys that go to a place in the list, whatever is chosen in it: the start of an option's words, or `Home` or `End`. */
  readonly keys: readonly string[];
  /** How many arrow keys lead on from there, up where negative. */
  readonly steps: number;
}

/** As many options away the arrow keys alone lead to one. */
export const NEAR_OPTIONS = 20;

/** The longest start of an option's words that is typed. */
const LONGEST_START = 40;

/**
 * An open list takes keys that follow one another within a second for the
 * start of one word (measured in both browsers); later ones begin another.
 * Keys further apart than this are not relied on.
 */
export const SEARCH_GAP_MS = 800;
/** How long the hand rests before it types the start again. */
export const SEARCH_OVER_MS = 1_200;

/** Letters that Chrome's search takes for others, though they are no letter with an accent. */
const ALIKE: Readonly<Record<string, string>> = {
  ß: 'ss',
  æ: 'ae',
  œ: 'oe',
  ø: 'o',
  đ: 'd',
  ð: 'd',
  ł: 'l',
  ı: 'i',
};

/** Words as the search of either browser may compare them: what is alike here may be alike there. */
function plain(words: string): string {
  return words
    .toLowerCase()
    .normalize('NFKD')
    .replace(/[\p{M}\p{Cf}]/gu, '')
    .replace(/[ßæœøđðłı]/g, (letter) => ALIKE[letter] ?? letter)
    .replace(/\s+/g, ' ')
    .trimStart();
}

/**
 * The shortest way to an option of an open list. One that is near is
 * reached with the arrow keys. To a far one a person types how it begins:
 * no page tells what the list then stands at, so the hand types only a
 * start that no other option has, in either browser. Where the option has
 * none (`Item 20` in a list with `Item 200`) it types that of one beside it
 * and goes on with the arrow keys, or begins at an end of the list. How far
 * `PageDown` goes hangs on how large the list was drawn, so it is not used.
 *
 * @param types whether the persona's keyboard has a key for a character.
 */
export function wayTo(
  { steps, list }: Pick<SelectState, 'steps' | 'list'>,
  types: (character: string) => boolean,
): OptionWay {
  const arrows: OptionWay = { keys: [], steps };
  let best = arrows;
  if (list === undefined) {
    return arrows;
  }
  const { offered, wanted, others } = list;
  const cost = (way: OptionWay) => way.keys.length + Math.abs(way.steps);
  const better = (way: OptionWay) => {
    best = cost(way) < cost(best) ? way : best;
  };
  const starts = new Map<string, number>();
  for (const words of [...offered, ...others].map(plain)) {
    for (let length = 1; length <= Math.min(words.length, LONGEST_START); length += 1) {
      const start = words.slice(0, length);
      starts.set(start, (starts.get(start) ?? 0) + 1);
    }
  }
  const startOf = (words: string): string[] | null => {
    const typed: string[] = [];
    for (const character of Array.from(words.trimStart().toLowerCase()).slice(0, LONGEST_START)) {
      if (!types(character)) {
        return null;
      }
      typed.push(character);
      // The same letter again and again goes from one option to the next.
      const goesOn = typed.length > 1 && typed.every((each) => each === typed[0]);
      if (!goesOn && starts.get(plain(typed.join(''))) === 1) {
        return typed;
      }
    }
    return null;
  };
  // Its own start before any other's.
  const own = startOf(offered[wanted] ?? '');
  if (own !== null) {
    better({ keys: own, steps: 0 });
    return best;
  }
  for (let away = 1; away < cost(best); away += 1) {
    for (const at of [wanted - away, wanted + away]) {
      const keys = startOf(offered[at] ?? '');
      if (keys !== null) {
        better({ keys, steps: wanted - at });
      }
    }
  }
  if (best === arrows) {
    better({ keys: ['Home'], steps: wanted });
    better({ keys: ['End'], steps: wanted - (offered.length - 1) });
  }
  return best;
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
  const steps = Math.sign(to - from) * (passed.length + 1);
  const words = (which) => which.map((option) => option.label.slice(0, 200));
  const stops = Math.abs(steps) > ${String(NEAR_OPTIONS)} ? options.filter((option) => how(option) === 'offered') : [];
  const list = stops.includes(wanted) ? { offered: words(stops), wanted: stops.indexOf(wanted), others: words(options.filter((option) => !stops.includes(option))) } : undefined;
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
  return { is: how(wanted), steps, ...(list ? { list } : {}), open, option: ':is(' + selector + ')' + path };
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
