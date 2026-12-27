import {
  CONSENT_ANSWER_ALLOWANCE_MS,
  DEFAULT_CONSENT_LOOK_MS,
  type ConsentAnswer,
  type ConsentOptions,
  type ConsentPlatform,
  type ConsentReport,
  type ConsentText,
} from '@kage/contract';

import { InputCovered, systemClock, type Clock, type Point } from './behavior/device.js';
import { BehaviorError, VIEW_MARGIN, type Human } from './behavior/human.js';
import type { EngineLog } from './engine.js';
import type { SeededRandom } from './seeded-random.js';
import { SEEN } from './seen.js';

/**
 * Answering a site's consent dialog by hand (spec §10.4, F89, ADR 0018).
 *
 * Before its first scroll, and between two turns of the wheel until it has
 * seen one, the persona looks for a dialog the request's recognisers know:
 * a platform's dialog, or else a button that says one of the fallback's
 * phrases inside an element that marks a consent dialog. Every look is a
 * read in the isolated world, which the page cannot notice. A dialog it
 * sees is answered as a person answers it: the persona reads it for a
 * moment, the pointer travels to the control the request's answer names,
 * rests, and the button goes down only where what the pointer rests on is
 * that control. Where the answer is a refusal and the first layer has
 * none, the persona opens the settings layer the same way and clicks its
 * plain refusal, else its save where every choice reads off; it never
 * turns a choice, and with neither it leaves the dialog (owner,
 * 2026-12-21). Nothing is clicked by a script and nothing of the page is
 * changed; what the site keeps of the answer stays in the persona's
 * profile.
 *
 * What it answers is the setting of the site that shows the dialog, and not
 * of the site the request asked for (F313): every read is one of a host.
 * A look that finds another host's document in the tab is taken again as
 * that host's setting says; every other read finds nothing there, and a hand
 * that was on its way when the tab went on to another site presses nothing,
 * and looks anew where the visit goes on (a read the navigation cut ends the
 * hand's work, as ever: F192).
 *
 * Everything the answer draws comes from a stream of its own, so that a
 * page without a dialog replays draw for draw as one that was never looked at.
 */

/** A selector the session understands besides CSS: a control or dialog of a consent dialog, as JSON. */
export const CONSENT_PREFIX = 'kage-consent:';
/** The id the report gives the fallback by visible text. */
export const CONSENT_TEXT_ID = 'text';
/** How often the persona looks again for a dialog a platform has yet to show: reads, no input. */
const LOOK_EVERY_MS = 200;
/** How often, and how far apart, the persona looks whether a dialog went away after the click. */
const GONE_LOOKS = 12;
const GONE_LOOK_MS = 150;
/** How often one look is taken again as the tab turned out to show another host's document. */
const HOST_LOOKS = 3;
/** How often the hand goes to the control before it gives up: as for a link, twice. */
const HOVER_ATTEMPTS = 2;
/** How often, and how far apart, the persona looks for the settings layer it opened: about two seconds. */
const PANEL_LOOKS = 10;
const PANEL_LOOK_MS = 200;
/**
 * The longest the answer goes on starting another step (a click, a look for
 * the settings layer): what is left of {@link CONSENT_ANSWER_ALLOWANCE_MS}
 * is for one step under way and the looks that the dialog went away.
 */
const ANSWER_STEPS_MS = CONSENT_ANSWER_ALLOWANCE_MS - 15_000;

/**
 * What finds an element of a consent dialog: a platform's selectors (in the
 * open shadow root of `host` where it has one), or a button of the fallback
 * that says one of `phrases` inside an element marked by one of
 * `container`'s words.
 */
export type ConsentFind =
  | {
      readonly host: string | null;
      readonly selectors: readonly string[];
      /** A dialog or a layer, not a control: any part of it in the window is enough. */
      readonly area?: true;
      /** For the choices of a settings layer: the layer, whose every other choice counts too. */
      readonly panel?: readonly string[];
    }
  | {
      readonly container: readonly string[];
      readonly phrases: readonly string[];
      /** Phrases of which one is said by another button in reach of the same dialog. */
      readonly beside?: readonly string[];
      /**
       * Those of `phrases` that are one word, which does not say what it
       * refuses ("Decline"): one counts only in a dialog whose text says
       * "cookie", with a control that says one of `accept` (F332).
       */
      readonly bare?: { readonly phrases: readonly string[]; readonly accept: readonly string[] };
    };

/** A look that saw no dialog. */
const NOTHING_SEEN: ConsentLook = {
  platform: null,
  index: -1,
  marker: false,
  reject: false,
  accept: false,
  settings: false,
};

/** What a look for one host says of a tab that shows another's document. */
export interface ConsentElsewhere {
  /** The host of the document the tab shows. */
  readonly elsewhere: string;
}

/** What finds a button of the fallback. */
type TextFind = Extract<ConsentFind, { readonly phrases: readonly string[] }>;

/** What the persona is asked about the dialogs of one site: an answer, and how a dialog is recognised. */
export type ConsentAsk = Omit<ConsentOptions, 'answer' | 'sites'> & {
  readonly answer: ConsentAnswer;
};

/**
 * What the persona is asked on the site at `host`: the answer of the nearest
 * `domain` that names it, else the request's; `null` where its dialogs are
 * left. A page of no host (`about:blank`) has the request's.
 */
export function consentAskOf(options: ConsentOptions, host: string): ConsentAsk | null {
  const named = new Map(options.sites.map((site) => [site.domain, site.answer]));
  let answer = options.answer;
  let domain = host.replace(/\.$/, '');
  while (domain !== '') {
    const own = named.get(domain);
    if (own !== undefined) {
      answer = own;
      break;
    }
    const dot = domain.indexOf('.');
    domain = dot < 0 ? '' : domain.slice(dot + 1);
  }
  return answer === 'leave' ? null : { ...options, answer };
}

/** What one look at the page found. */
export interface ConsentLook {
  /** The platform whose dialog shows, `text` for the fallback; `null` for none. */
  readonly platform: string | null;
  /** Its place in the request's list; -1 for the fallback and for none. */
  readonly index: number;
  /** Whether a platform's marker is on the page. */
  readonly marker: boolean;
  /**
   * Whether the control that refuses is in the hand's reach. For a persona
   * that refuses, one of the fallback that does not say what it refuses is
   * none: its box is a dialog the persona saw and leaves (F332).
   */
  readonly reject: boolean;
  /** Whether the control that accepts is in the hand's reach. */
  readonly accept: boolean;
  /**
   * Whether the control that opens the settings layer is in reach, and the
   * dialog shows no refusal further down that a scroll would bring.
   */
  readonly settings: boolean;
}

/**
 * Statements that define, besides {@link SEEN}, what finds the parts of a
 * dialog. `findIn(find)`: the first element of a {@link ConsentFind} within
 * the hand's reach (its middle in the window, off the edges by the margin
 * {@link Human} keeps, so that going to it never scrolls the page), with
 * its boxes there, or `null`; an `area` is found where any of it shows in
 * the window. `saying(find)`: the fallback's buttons that say one of its
 * phrases, each with the outermost element that marks a consent dialog
 * around it. `choicesOff(find)` and `largest(boxes)`.
 *
 * A selector the browser refuses finds nothing. A button of the fallback is
 * a `button` that submits no form, an `input` of type `button`, an `a` that
 * leads nowhere (no `href`, a fragment or `javascript:`), or an element
 * with the role `button`, inside an element that marks a consent dialog:
 * one whose `id`, `class` or `aria-label` holds a word of `container`, or a
 * `dialog` (or role `dialog`, `alertdialog`) whose text says "cookie", the
 * one word every language of the file shares, and so no newsletter or age
 * gate that names a privacy policy. Words that two buttons of one dialog
 * say are neither's: a "Reject" beside each purpose turns that purpose, and
 * is no refusal of them all. Nor does an element's name say what a refusal
 * of one word ("Decline") refuses: one that the find names as `bare` counts
 * only where the dialog's text (that of no script or style) says "cookie"
 * and something in the dialog accepts too, be it a link or a button of a
 * form, which are never pressed (F332). One look reads a bounded part of a
 * page.
 */
const FINDER = `
  let steps = 200000;
  const spend = (cost) => { steps -= cost; return steps > 0; };
  // Without a doctype the document's element may be lower than the window (F684).
  const high = Math.min(innerHeight, scroller.clientHeight || innerHeight);
  const inWindow = (rect) => rect.right > 0 && rect.bottom > 0 && rect.left < innerWidth && rect.top < high;
  const inReach = (rect) => {
    const x = rect.left + rect.width / 2;
    const y = rect.top + rect.height / 2;
    return x > 0 && x < innerWidth && y >= ${String(VIEW_MARGIN)} && y <= high - ${String(VIEW_MARGIN)};
  };
  const shownBoxes = (element) => (spend(20) ? boxes(element) : []);
  const classOf = (node) => (typeof node.className === 'string' ? node.className : (node.getAttribute('class') || ''));
  const walk = (node) => document.createTreeWalker(node, 5);
  // What an element says, white space collapsed, in lower case; null where it is longer than any phrase.
  const sayingOf = (element) => {
    let said = '';
    if (element.localName === 'input') said = element.value;
    else {
      const nodes = walk(element);
      while (nodes.nextNode()) {
        if (!spend(1)) return null;
        const node = nodes.currentNode;
        if (node.nodeType !== 3) continue;
        if (node.data.length > 5000) return null;
        said = (said + node.data).replace(/\\s+/g, ' ');
        if (said.length > 302) return null;
      }
    }
    return said.length > 5000 ? null : said.replace(/\\s+/g, ' ').trim().toLowerCase();
  };
  const dialogs = new Map();
  const texts = new Map();
  // Whether a dialog holds the word; \`text\`: in what it says, and not in a script or a style of its own.
  const saysCookie = (dialog, text = false) => {
    const known = text ? texts : dialogs;
    if (known.has(dialog)) return known.get(dialog);
    let says = false;
    const nodes = walk(dialog);
    while (!says && nodes.nextNode()) {
      const node = nodes.currentNode;
      if (!spend(node.nodeType === 3 ? 1 + node.data.length / 200 : 1)) break;
      says = node.nodeType === 3 && node.data.toLowerCase().includes('cookie')
        && !(text && /^(script|style|noscript)$/.test(node.parentElement.localName));
    }
    known.set(dialog, says);
    return says;
  };
  const outermostOf = (element, words) => {
    let found = null;
    for (let node = element.parentElement; node && node !== document.body; node = node.parentElement) {
      if (!spend(1)) return null;
      const named = ((node.id || '') + ' ' + classOf(node) + ' ' + (node.getAttribute('aria-label') || '')).toLowerCase();
      if (words.some((word) => named.includes(word))
        || ((node.localName === 'dialog' || /^(alert)?dialog$/i.test(node.getAttribute('role') || '')) && saysCookie(node))) found = node;
    }
    return found;
  };
  const pressable = (element) => {
    if (element.localName === 'button') return !(element.form && element.type === 'submit');
    if (element.localName === 'input') return element.type === 'button';
    if (element.localName === 'a') {
      const href = element.getAttribute('href');
      return href === null || href.startsWith('#') || /^javascript:/i.test(href);
    }
    return true;
  };
  const plain = (phrase) => phrase.replace(/\\s+/g, ' ').trim().toLowerCase();
  const saying = (find, pressed = true) => {
    const words = find.container.map((word) => word.toLowerCase()).filter((word) => word !== '');
    if (words.length === 0 || !document.body) return [];
    const phrases = new Set(find.phrases.map(plain));
    const found = [];
    for (const element of document.querySelectorAll('button, input[type="button" i], input[type="submit" i], a, [role="button" i]')) {
      if (!spend(1)) return [];
      const said = sayingOf(element);
      if (said === null || !phrases.has(said) || (pressed && !pressable(element))) continue;
      const dialog = outermostOf(element, words);
      if (dialog === null) continue;
      const shown = shownBoxes(element);
      if (shown.length > 0) found.push({ element, said, dialog, shown });
    }
    return found;
  };
  const same = (one, other) => one.element === other.element || one.element.contains(other.element) || other.element.contains(one.element);
  const rootOf = (find) => {
    if (find.host === null) return document;
    let host = null;
    try { host = document.querySelector(find.host); } catch (error) { host = null; }
    return host && host.shadowRoot ? host.shadowRoot : null;
  };
  const allOf = (find, selectors) => {
    const within = rootOf(find);
    const found = [];
    for (const selector of within ? selectors : []) {
      try { for (const element of within.querySelectorAll(selector)) { if (!spend(1)) return []; found.push(element); } } catch (error) { continue; }
    }
    return found;
  };
  const findIn = (find) => {
    if (Array.isArray(find.selectors)) {
      for (const element of allOf(find, find.selectors)) {
        const seen = shownBoxes(element).filter(find.area === true ? inWindow : inReach);
        if (seen.length > 0) return { element, seen };
      }
      return null;
    }
    const found = saying(find);
    const bare = new Set(find.bare ? find.bare.phrases.map(plain) : []);
    const accepting = found.some((one) => bare.has(one.said)) ? saying({ container: find.container, phrases: find.bare.accept }, false) : [];
    for (const one of found) {
      if (!spend(found.length)) return null;
      if (found.some((other) => other.said === one.said && other.dialog === one.dialog && !same(one, other))) continue;
      const seen = one.shown.filter(inReach);
      if (seen.length === 0) continue;
      if (bare.has(one.said) && !(accepting.some((other) => other.dialog === one.dialog) && saysCookie(one.dialog, true))) continue;
      // A box whose one word is left is no dialog of cookies: what accepts there says nothing of one.
      if (accepting.some((other) => other.element === one.element)
        && found.some((other) => bare.has(other.said) && other.dialog === one.dialog) && !saysCookie(one.dialog, true)) continue;
      if (find.beside && !saying({ container: find.container, phrases: find.beside }).some((other) => other.dialog === one.dialog && other.shown.some(inReach))) continue;
      return { element: one.element, seen, dialog: one.dialog };
    }
    return null;
  };
  // On, or not readable as off: a switch that says neither is not off.
  const toggleOn = (toggle) => {
    if (toggle.localName === 'input') return toggle.type === 'checkbox' ? toggle.checked === true : true;
    const checked = toggle.getAttribute('aria-checked');
    const pressed = toggle.getAttribute('aria-pressed');
    if (checked === null && pressed === null) return true;
    return (checked !== null && checked !== 'false') || (pressed !== null && pressed !== 'false');
  };
  const toggleCounted = (toggle) => !(toggle.disabled === true || toggle.getAttribute('aria-disabled') === 'true');
  // A radio or a select cannot be read as off, and so is on (\`toggleOn\`).
  const TOGGLES = 'input[type="checkbox" i], input[type="radio" i], select, [role="switch" i], [role="checkbox" i], [role="radio" i], [aria-checked], [aria-pressed]';
  const choicesOff = (find) => {
    let named = [];
    let layers = [];
    if (Array.isArray(find.selectors)) {
      named = allOf(find, find.selectors).filter(toggleCounted);
      layers = allOf(find, find.panel || []);
      if (named.length === 0) return false;
    } else {
      const save = findIn(find);
      if (save === null) return false;
      layers = [save.dialog];
    }
    if (layers.length === 0) return false;
    // Every other choice the layer draws counts too: a style may hide the
    // box of one behind its label, so what is laid out is enough.
    const toggles = new Set(named);
    for (const layer of layers) {
      for (const toggle of layer.querySelectorAll(TOGGLES)) {
        if (!spend(1)) return false;
        if (toggleCounted(toggle) && toggle.getClientRects().length > 0) toggles.add(toggle);
      }
    }
    return toggles.size > 0 && Array.from(toggles).every((toggle) => !toggleOn(toggle));
  };
  const largest = (seen) => seen.reduce((best, rect) => (rect.width * rect.height > best.width * best.height ? rect : best));
`;

/** A platform as the page's script reads it. */
const platformOnPage = (platform: ConsentPlatform) => ({
  id: platform.id,
  host: platform.shadow_host,
  marker: platform.marker,
  dialog: platform.dialog,
  reject: platform.reject,
  accept: platform.accept,
  settings: platform.settings,
});

/**
 * One look at the page: the first platform whose dialog a reader can see,
 * with which of its two controls a reader can see; else the fallback's
 * button, either; and whether any platform's marker is on the page. Where
 * the tab shows a document of another host than `host`, that is all it says.
 *
 * @param ask what is asked at `host`; `null` where its dialogs are left, and nothing is looked for.
 */
export function consentLookExpression(ask: ConsentAsk | null, host: string): string {
  const shown = `
    if (!document.documentElement) return null;
    if (location.hostname !== ${JSON.stringify(host)}) return { elsewhere: location.hostname };`;
  if (ask === null) {
    return `(() => {${shown}
    return ${JSON.stringify(NOTHING_SEEN)};
  })()`;
  }
  const platforms = JSON.stringify(ask.platforms.map(platformOnPage));
  const text = JSON.stringify(ask.text);
  return `(() => {${shown}
    ${SEEN}
    ${FINDER}
    const platforms = ${platforms};
    let marker = false;
    for (let index = 0; index < platforms.length; index += 1) {
      const platform = platforms[index];
      const own = (selectors) => ({ host: platform.host, selectors });
      if (findIn({ ...own(platform.dialog), area: true }) !== null) {
        const refusal = allOf(own([]), platform.reject).some((element) => shownBoxes(element).length > 0);
        return {
          platform: platform.id,
          index,
          marker: true,
          reject: findIn(own(platform.reject)) !== null,
          accept: findIn(own(platform.accept)) !== null,
          settings: !refusal && findIn(own(platform.settings)) !== null,
        };
      }
      for (const selector of marker ? [] : platform.marker) {
        try { if (document.querySelector(selector)) { marker = true; break; } } catch (error) { continue; }
      }
    }
    const text = ${text};
    if (text !== null) {
      // A dialog of the fallback is a refusal or an acceptance in reach, a
      // refusal that is left included; a settings button alone is a site's
      // way back to its settings, no dialog. The settings are opened only in
      // a dialog that has no refusal, pressed or left.
      const own = (phrases) => ({ container: text.container, phrases });
      const reject = findIn(${JSON.stringify(refusalOf(ask))}) !== null;
      const accepting = findIn(own(text.accept));
      const accept = accepting !== null;
      // The refusals are read first: where the look has read all it may, it
      // then finds no settings to open, not no refusal.
      const refusals = !reject && accept ? saying(own(text.reject)) : [];
      const opening = !reject && accept ? findIn({ ...own(text.settings), beside: text.accept }) : null;
      const settings = opening !== null
        && !refusals.some((other) => other.dialog === accepting.dialog || other.dialog === opening.dialog);
      if (reject || accept || findIn(own(text.reject)) !== null) return { platform: ${JSON.stringify(CONSENT_TEXT_ID)}, index: -1, marker, reject, accept, settings };
    }
    return { platform: null, index: -1, marker, reject: false, accept: false, settings: false };
  })()`;
}

/**
 * What a read of a document of another host than `host` ends with: nothing
 * of it is what is asked for, whatever it shows (F313).
 */
const unlessAt = (host: string, otherwise: 'null' | 'false'): string =>
  `if (!document.documentElement || location.hostname !== ${JSON.stringify(host)}) return ${otherwise};`;

/**
 * The box of a {@link ConsentFind} to aim at, in viewport pixels: the largest
 * of the first one a reader can see in a document of `host`.
 */
export function consentBoxExpression(find: ConsentFind, host: string): string {
  return `(() => {
    ${unlessAt(host, 'null')}
    ${SEEN}
    ${FINDER}
    const found = findIn(${JSON.stringify(find)});
    if (found === null) return null;
    const box = largest(found.seen);
    return { x: box.x, y: box.y, width: box.width, height: box.height };
  })()`;
}

/**
 * Whether what lies at a point of the viewport is the element of a
 * {@link ConsentFind}, or a part of it, and not something that lies over
 * it. Inside an open shadow root the root is asked again at the same point.
 */
export function consentAtExpression(find: ConsentFind, at: Point, host: string): string {
  const x = Math.round(at.x);
  const y = Math.round(at.y);
  return `(() => {
    ${unlessAt(host, 'false')}
    ${SEEN}
    ${FINDER}
    const found = findIn(${JSON.stringify(find)});
    if (found === null) return false;
    let hit = document.elementFromPoint(${x}, ${y});
    for (let depth = 0; hit && hit.shadowRoot && depth < 8; depth += 1) {
      const inner = hit.shadowRoot.elementFromPoint(${x}, ${y});
      if (!inner || inner === hit) break;
      hit = inner;
    }
    return hit !== null && (hit === found.element || found.element.contains(hit));
  })()`;
}

/**
 * Whether every choice of a settings layer a {@link ConsentFind} names is
 * off, and at least one was read: what a platform's `choices` selectors
 * match, and every other choice its layer draws; or, for the fallback
 * (whose find is the save button), every choice of the consent dialog that
 * holds that button. A disabled choice is not counted. Anything that cannot
 * be read is not off.
 */
export function consentChoicesOffExpression(find: ConsentFind, host: string): string {
  return `(() => {
    ${unlessAt(host, 'false')}
    ${SEEN}
    ${FINDER}
    return choicesOff(${JSON.stringify(find)});
  })()`;
}

/**
 * Whether an element of a {@link ConsentFind} is in the hand's reach (an
 * `area`: shows in the window) in a document of `host`.
 */
export function consentShownExpression(find: ConsentFind, host: string): string {
  return `(() => {
    ${unlessAt(host, 'false')}
    ${SEEN}
    ${FINDER}
    return findIn(${JSON.stringify(find)}) !== null;
  })()`;
}

/**
 * The refusals of the fallback that are one word, with what accepts beside
 * them (F332); none for a persona that accepts, which presses no refusal.
 */
function bareOf(options: ConsentAsk, text: ConsentText): Pick<TextFind, 'bare'> {
  const phrases = (options.answer === 'reject' ? text.reject : []).filter(
    (phrase) => !/\s/.test(phrase.trim()),
  );
  return phrases.length === 0 ? {} : { bare: { phrases, accept: text.accept } };
}

/** What finds the refusal of the fallback's first layer; `null` without a fallback. */
function refusalOf(options: ConsentAsk): TextFind | null {
  const text = options.text;
  return text === null
    ? null
    : { container: text.container, phrases: text.reject, ...bareOf(options, text) };
}

/** What finds the control of an answer, for what a look found. */
export function controlOf(
  options: ConsentAsk,
  look: ConsentLook,
  answer: ConsentAnswer,
): ConsentFind | null {
  if (look.index >= 0) {
    const platform = options.platforms[look.index];
    return platform === undefined
      ? null
      : { host: platform.shadow_host, selectors: platform[answer] };
  }
  const text = options.text;
  if (text === null || answer === 'reject') {
    return refusalOf(options);
  }
  return { container: text.container, phrases: text.accept };
}

/** What finds the dialog itself, for what a look found: a platform's dialog, or any of the fallback's buttons. */
export function dialogOf(options: ConsentAsk, look: ConsentLook): ConsentFind | null {
  if (look.index >= 0) {
    const platform = options.platforms[look.index];
    return platform === undefined
      ? null
      : { host: platform.shadow_host, selectors: platform.dialog, area: true };
  }
  const text = options.text;
  return text === null
    ? null
    : {
        container: text.container,
        phrases: [...text.reject, ...text.accept],
        // After a refusal, a box the persona would leave for its one-word
        // refusal is no sign that the dialog it answered still shows, nor is
        // what accepts there.
        ...bareOf(options, text),
      };
}

/** What finds the control on the first layer that opens the settings layer, for what a look found. */
export function settingsOf(options: ConsentAsk, look: ConsentLook): ConsentFind | null {
  if (look.index >= 0) {
    const platform = options.platforms[look.index];
    return platform === undefined || platform.settings.length === 0
      ? null
      : { host: platform.shadow_host, selectors: platform.settings };
  }
  const text = options.text;
  return text === null || text.settings.length === 0
    ? null
    : { container: text.container, phrases: text.settings, beside: text.accept };
}

/** What finds the parts of a settings layer: its plain refusal, its save, its choices, and itself. */
export interface ConsentPanel {
  /** The plain refusal ("Reject all"); `null` for none. */
  readonly reject: ConsentFind | null;
  /** The save of the choices as shown; `null` for none. */
  readonly save: ConsentFind | null;
  /** The choices whose state the save keeps; `null` where `save` is. */
  readonly choices: ConsentFind | null;
  /** What shows that the layer is open. */
  readonly shown: ConsentFind;
}

/** The settings layer of what a look found; `null` where nothing on it could be answered. */
export function panelOf(options: ConsentAsk, look: ConsentLook): ConsentPanel | null {
  if (look.index >= 0) {
    const platform = options.platforms[look.index];
    if (platform === undefined) {
      return null;
    }
    const host = platform.shadow_host;
    const find = (selectors: readonly string[]) =>
      selectors.length === 0 ? null : { host, selectors };
    const reject = find(platform.panel_reject);
    const panel = platform.panel;
    // A save is only clicked where the whole layer can be read.
    const choices =
      panel.length === 0 || platform.choices.length === 0
        ? null
        : { host, selectors: platform.choices, panel };
    const save = choices === null ? null : find(platform.panel_save);
    const shown =
      panel.length > 0
        ? { host, selectors: panel, area: true as const }
        : find([...platform.panel_reject, ...platform.panel_save]);
    return shown === null || (reject === null && save === null)
      ? null
      : { reject, save, choices: save === null ? null : choices, shown };
  }
  const text = options.text;
  if (text === null) {
    return null;
  }
  const find = (phrases: readonly string[]) =>
    phrases.length === 0 ? null : { container: text.container, phrases };
  // Of its own: a first layer's "Reject" is, on a settings layer, often one purpose's.
  const reject = find(text.panel_reject);
  // The save button of the fallback finds its own dialog's choices.
  const save = find(text.save);
  const shown = find([...text.panel_reject, ...text.save]);
  return shown === null || (reject === null && save === null)
    ? null
    : { reject, save, choices: save, shown };
}

/** How the session lets the persona look at its page. Every method only reads. */
export interface ConsentPage {
  /** The host the request asked for: whose document the first look expects. */
  readonly host: string;
  /**
   * One look, for what is asked at `host` ({@link consentLookExpression});
   * `null` when the page could not be read (the answer then stops looking).
   */
  look(ask: ConsentAsk | null, host: string): Promise<ConsentLook | ConsentElsewhere | null>;
  /** Whether the pointer rests on the element in a document of `host`, and not on something over it. */
  onControl(find: ConsentFind, host: string): Promise<boolean>;
  /** Whether the element is in reach there (an `area`: in the window); `null` for one not read. */
  shows(find: ConsentFind, host: string): Promise<boolean | null>;
  /** Whether every choice of a settings layer is off there, and at least one was read. */
  choicesOff(find: ConsentFind, host: string): Promise<boolean>;
}

/** The report of a persona that saw no dialog, by what it was asked; `null` where nothing was. */
const notSeen = (ask: ConsentAsk | null): ConsentReport | null =>
  ask === null
    ? null
    : { outcome: 'not_seen', platform: null, asked: ask.answer, answered: null, layer: null };

/** What of the hand the answer uses. */
export type ConsentHandParts = Pick<Human, 'aside' | 'hover' | 'pressButton' | 'drawThinking'>;

/** What a consent selector of the hand finds, and in a document of which host. */
export interface ConsentAim {
  readonly find: ConsentFind;
  readonly host: string;
}

/** The selector that has the hand go to an element in a document of `host`. */
export const consentSelector = (find: ConsentFind, host: string): string =>
  CONSENT_PREFIX + JSON.stringify({ find, host } satisfies ConsentAim);

/** What a selector of the hand finds, for the session's surface: `null` when it is no consent selector. */
export function consentFindOf(selector: string): ConsentAim | null {
  if (!selector.startsWith(CONSENT_PREFIX)) {
    return null;
  }
  // Only the hand writes such a selector; another that says it is one is
  // none, and is refused as the CSS it is not.
  try {
    return JSON.parse(selector.slice(CONSENT_PREFIX.length)) as ConsentAim;
  } catch {
    return null;
  }
}

/**
 * The answer to the consent dialog of one navigation. {@link first} looks
 * before the first scroll, {@link between} between two turns of the wheel;
 * once the persona acted on a dialog nothing is looked for again; one that
 * showed nothing to click is looked at again as the page is read, as its
 * controls may still be drawn or scrolled to. {@link report} says
 * what it saw and answered.
 */
export class ConsentHand {
  private done = false;
  /** The host whose document the looks expect, and what is asked there. */
  private host: string;
  private ask: ConsentAsk | null;
  private result: ConsentReport | null;
  /** What dialogs of sites the tab has left took of the answer's time. */
  private spent = 0;

  constructor(
    private readonly options: ConsentOptions,
    private readonly page: ConsentPage,
    private readonly hand: ConsentHandParts,
    /** The stream of the answer, of its own (see the module's comment). */
    private readonly random: SeededRandom,
    private readonly log: EngineLog,
    private readonly clock: Clock = systemClock,
  ) {
    this.host = page.host;
    this.ask = consentAskOf(options, this.host);
    this.result = notSeen(this.ask);
  }

  /** What the persona saw and answered so far; `null` where the site's dialogs are left. */
  get report(): ConsentReport | null {
    return this.result;
  }

  /** One look, for what is asked on the site whose document the tab shows (F313). */
  private async look(): Promise<ConsentLook | null> {
    for (let looks = 0; looks < HOST_LOOKS; looks += 1) {
      const looked = await this.page.look(this.ask, this.host);
      if (looked === null || !('elsewhere' in looked)) {
        return looked;
      }
      this.arrive(looked.elsewhere);
      if (this.result === null || this.result.outcome === 'not_seen') {
        this.result = notSeen(this.ask);
      }
    }
    // The tab goes from site to site: there is nothing to see on it yet.
    return NOTHING_SEEN;
  }

  /** The tab shows a document of `host`: what is asked is that site's to say. */
  private arrive(host: string): void {
    this.host = host;
    this.ask = consentAskOf(this.options, host);
  }

  /**
   * Whether the tab went on to another site while the persona was about a
   * dialog it has not answered: that dialog is gone, and nothing was seen yet
   * of the site the tab came to.
   */
  private async wentOn(): Promise<boolean> {
    const looked = await this.page.look(null, this.host);
    if (looked === null || !('elsewhere' in looked)) {
      return false;
    }
    this.arrive(looked.elsewhere);
    this.result = notSeen(this.ask);
    this.done = false;
    return true;
  }

  /**
   * Looks for a dialog before the first scroll, and answers one it sees.
   * Where a platform's marker is on the page and no dialog shows yet, it
   * looks again for a while drawn from the answer's stream between half of
   * `look_ms` and all of it, as a person waits a moment for a page that is
   * still drawing; with no marker nothing is waited for.
   *
   * @returns whether the hand did anything.
   */
  async first(): Promise<boolean> {
    return this.done ? false : this.answer(await this.awaited(Number.POSITIVE_INFINITY));
  }

  /** A look, taken again for a while where a dialog may still be drawn, `latest` at the longest. */
  private async awaited(latest: number): Promise<ConsentLook | null> {
    let look = await this.look();
    const longest = this.options.look_ms ?? DEFAULT_CONSENT_LOOK_MS;
    if (look !== null && look.platform === null && look.marker && longest > 0) {
      const until = Math.min(latest, this.clock.now() + this.random.uniform(longest / 2, longest));
      while (look?.platform === null && this.ask !== null && this.clock.now() < until) {
        await this.clock.sleep(Math.min(LOOK_EVERY_MS, until - this.clock.now()));
        look = await this.look();
      }
    }
    return look;
  }

  /**
   * Looks for a dialog between two turns of the wheel, until the persona
   * acted on one, and answers one it sees.
   *
   * @returns whether the hand did anything.
   */
  async between(): Promise<boolean> {
    return this.done ? false : this.answer(await this.look());
  }

  private answer(look: ConsentLook | null): Promise<boolean> {
    if (look === null) {
      // The page could not be read: nothing more is looked for.
      this.done = true;
      return Promise.resolve(false);
    }
    if (look.platform === null || this.ask === null) {
      return Promise.resolve(false);
    }
    this.done = true;
    return this.answerShown(this.ask, look, look.platform);
  }

  private async answerShown(
    ask: ConsentAsk,
    look: ConsentLook,
    platform: string,
  ): Promise<boolean> {
    const asked = ask.answer;
    const control = look[asked] ? controlOf(ask, look, asked) : null;
    const dialog = dialogOf(ask, look);
    // Where the first layer has no refusal, a person who refuses opens the
    // settings (owner, 2026-12-21); one who accepts never needs to.
    const settings =
      control === null && asked === 'reject' && look.settings ? settingsOf(ask, look) : null;
    const panel = settings === null ? null : panelOf(ask, look);
    if (dialog === null || (control === null && (settings === null || panel === null))) {
      if (this.result?.outcome !== 'no_control' || this.result.platform !== platform) {
        this.log.info(
          { platform, asked },
          'a consent dialog showed with no control in reach for the answer asked: it is left',
        );
      }
      this.result = { outcome: 'no_control', platform, asked, answered: null, layer: 1 };
      this.done = false;
      return false;
    }
    // Seen, nothing pressed yet: what the report says should the page go
    // on to another document from here (the hand's work ends with it).
    this.result = { outcome: 'not_on_control', platform, asked, answered: null, layer: 1 };
    const start = this.clock.now() - this.spent;
    const until = start + ANSWER_STEPS_MS;
    const ended = await this.hand.aside(this.random, async (): Promise<Ended> => {
      if (control !== null) {
        return this.click(control, 1, until);
      }
      if (settings === null || panel === null) {
        return { clicked: false, layer: 1, missed: 'not_on_control' };
      }
      const opened = await this.click(settings, 1, until);
      if (!opened.clicked) {
        return opened;
      }
      // The settings are open, nothing is answered yet.
      this.result = { outcome: 'no_control', platform, asked, answered: null, layer: 2 };
      // The settings layer draws: the persona looks at it for a moment.
      let next: ConsentFind | null = null;
      let open = false;
      for (
        let looked = 0;
        looked < PANEL_LOOKS && next === null && this.clock.now() < until;
        looked += 1
      ) {
        await this.clock.sleep(PANEL_LOOK_MS);
        open = open || (await this.page.shows(panel.shown, this.host)) === true;
        next = await this.panelControl(panel);
      }
      if (next === null) {
        const late = this.clock.now() >= until;
        return {
          clicked: false,
          layer: 2,
          missed: late ? 'out_of_time' : open ? 'no_control' : 'not_shown',
        };
      }
      const saving = next === panel.save && panel.choices !== null ? panel.choices : null;
      return this.click(next, 2, until, saving);
    });
    const layer = ended.layer;
    if (!ended.clicked) {
      if (await this.wentOn()) {
        this.log.info(
          { platform, asked, layer },
          'the tab went on to another site before a consent dialog was answered: the persona looks there',
        );
        const next = await this.awaited(until);
        this.spent = this.clock.now() - start;
        await this.answer(next);
        return true;
      }
      if (['no_control', 'not_shown', 'out_of_time'].includes(ended.missed ?? '')) {
        this.result = { outcome: 'no_control', platform, asked, answered: null, layer };
        this.log.info(
          { platform, asked, layer, missed: ended.missed },
          'the persona left a consent dialog: nothing it may click showed in time',
        );
        return true;
      }
      this.result = { outcome: 'not_on_control', platform, asked, answered: null, layer };
      this.log.warn(
        { platform, asked, layer, missed: ended.missed },
        'the hand did not come to rest on the control of the consent dialog, so it did not click',
      );
      return true;
    }
    // Clicked: what the site does with it is the site's. A page that goes
    // on to another document ends the look here, and the answer stands.
    this.result = { outcome: 'answered', platform, asked, answered: asked, layer };
    // A look that could not read the page says nothing either way; only one
    // that read the dialog shown, and never gone, is `still_shown`.
    let shown = false;
    for (
      let looked = 0;
      looked < GONE_LOOKS && this.clock.now() < start + CONSENT_ANSWER_ALLOWANCE_MS;
      looked += 1
    ) {
      await this.clock.sleep(GONE_LOOK_MS);
      const first = await this.page.shows(dialog, this.host);
      const second =
        panel !== null && layer === 2 ? await this.page.shows(panel.shown, this.host) : false;
      if (first === false && second === false) {
        this.log.info(
          { platform, answered: asked, layer },
          'the persona answered a consent dialog',
        );
        return true;
      }
      shown = shown || first === true || second === true;
    }
    if (!shown) {
      this.log.warn(
        { platform, answered: asked, layer },
        'the persona answered a consent dialog, and the page could not be read after',
      );
      return true;
    }
    this.result = { outcome: 'still_shown', platform, asked, answered: asked, layer };
    this.log.warn(
      { platform, answered: asked, layer },
      'the persona clicked the control of a consent dialog and the dialog still shows',
    );
    return true;
  }

  /**
   * The control of an open settings layer the persona clicks: its plain
   * refusal where one shows, else its save where every choice reads off;
   * `null` for neither (yet).
   */
  private async panelControl(panel: ConsentPanel): Promise<ConsentFind | null> {
    if (panel.reject !== null && (await this.page.shows(panel.reject, this.host)) === true) {
      return panel.reject;
    }
    if (
      panel.save !== null &&
      panel.choices !== null &&
      (await this.page.shows(panel.save, this.host)) === true &&
      (await this.page.choicesOff(panel.choices, this.host))
    ) {
      return panel.save;
    }
    return null;
  }

  /**
   * One click of the hand, inside the answer's own stream: the persona reads
   * a moment, the pointer goes to the control (twice at most), and the
   * button goes down only where it rests on it. A save is pressed only where
   * every choice still reads off once the pointer rests on it. Whether it
   * rests there is the last thing read before the press, and both are read
   * again where the hand had to wait for its page first (a message over it).
   */
  private async click(
    control: ConsentFind,
    layer: 1 | 2,
    until: number,
    saving: ConsentFind | null = null,
  ): Promise<Ended> {
    if (this.clock.now() >= until) {
      return { clicked: false, layer, missed: 'out_of_time' };
    }
    const selector = consentSelector(control, this.host);
    await this.clock.sleep(this.hand.drawThinking());
    let rests = false;
    try {
      for (
        let attempt = 0;
        attempt < HOVER_ATTEMPTS && !rests && (attempt === 0 || this.clock.now() < until);
        attempt += 1
      ) {
        await this.hand.hover(selector);
        rests = await this.page.onControl(control, this.host);
      }
    } catch (thrown) {
      if (!(thrown instanceof BehaviorError)) {
        throw thrown;
      }
      return { clicked: false, layer, missed: thrown.reason };
    }
    if (!rests) {
      return { clicked: false, layer, missed: 'not_on_control' };
    }
    const off = async () => saving === null || (await this.page.choicesOff(saving, this.host));
    if (!(await off())) {
      return { clicked: false, layer, missed: 'no_control' };
    }
    const there = () => this.page.onControl(control, this.host);
    if (saving !== null && !(await there())) {
      return { clicked: false, layer, missed: 'not_on_control' };
    }
    try {
      const pressed = await this.hand.pressButton(async () => (await off()) && (await there()));
      return { clicked: pressed, layer, missed: pressed ? null : 'not_on_control' };
    } catch (thrown) {
      if (!(thrown instanceof InputCovered)) {
        throw thrown;
      }
      // Something came in front as the button went down: looked at anew.
      return this.click(control, layer, until, saving);
    }
  }
}

/** How one stretch of the answer ended: a click, or why there was none, on which layer. */
interface Ended {
  readonly clicked: boolean;
  readonly layer: 1 | 2;
  readonly missed: string | null;
}
