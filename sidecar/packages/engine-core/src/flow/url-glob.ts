/**
 * The address patterns of `wait_for url` (spec §10.5), compared by the
 * sidecar itself: a driver's own wait for an address also waits for a
 * `load` event, which a page that comes back out of the browser's
 * back/forward cache never fires (follow-up F21).
 *
 * - `**` is any characters, slashes included;
 * - `*` is any characters except `/`;
 * - `{a,b}` is one of the alternatives, which may hold wildcards and braces;
 * - everything else is itself. A `?` is a question mark: addresses have one.
 *
 * A pattern is compared with the whole address. One that names no scheme
 * says where it begins: with a `/` it is a path on whatever origin the page
 * is on, and anything else that does not start with `*` may begin at the
 * start of the address or after any `/` of it: `listing?page=2` finds
 * `https://example.org/shop/listing?page=2`, and `example.org/a` finds
 * `https://example.org/a`. The fragment of an address counts only for a
 * pattern that has a `#`. An address longer than `MAX_URL_LENGTH`, its
 * fragment included, matches no pattern.
 *
 * An address is compared with a pattern in one pass: from character to
 * character, the walk keeps the places of the pattern it can be at.
 */

import { MAX_URL_LENGTH } from '@kage/contract';

/** The start of an address that names its scheme. */
const WITH_SCHEME = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//;
/** A scheme and a host and nothing after them. */
const ORIGIN_ONLY = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^/?#*]+$/;
/** The origin an address begins with. */
const ORIGIN = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^/?#]*/;

const SLASH = 0x2f;

/** What a place takes besides a character of its own, which is its code unit. */
const NOTHING = -1;
const ANYTHING = -2;
const ANYTHING_BUT_A_SLASH = -3;
/** What stands for a character after the last one of an address: no place takes it. */
const THE_END = -4;

/** The places of a pattern: before each of its characters, and at its end, which is the last. */
interface Places {
  /** The code unit each takes, which leads to the next place, or one of the above. A wildcard stays where it is. */
  readonly takes: Int32Array;
  /** The places the walk is at as well when it is at one, without a character of the address: all further on. */
  readonly leadsTo: readonly (readonly number[])[];
}

/** Which braces of a pattern have a partner: one without is a character like any other. */
function pairedBraces(pattern: string): Set<number> {
  const paired = new Set<number>();
  const open: number[] = [];
  for (let index = 0; index < pattern.length; index += 1) {
    if (pattern[index] === '{') {
      open.push(index);
    } else if (pattern[index] === '}') {
      const start = open.pop();
      if (start !== undefined) {
        paired.add(start).add(index);
      }
    }
  }
  return paired;
}

/** Reads a pattern. */
function placesOf(pattern: string): Places {
  const takes = new Int32Array(pattern.length + 1).fill(NOTHING);
  const leadsTo: number[][] = Array.from({ length: takes.length }, () => []);
  const paired = pairedBraces(pattern);
  /** The open braces around the character: where each leads to, and the commas between its alternatives. */
  const around: { readonly alternatives: number[]; readonly commas: number[] }[] = [];
  let index = 0;
  while (index < pattern.length) {
    const place = index;
    const character = pattern[place];
    const inside = around.at(-1);
    index += 1;
    if (character === '*') {
      takes[place] = ANYTHING_BUT_A_SLASH;
      while (pattern[index] === '*') {
        takes[place] = ANYTHING;
        index += 1;
      }
      leadsTo[place] = [index];
    } else if (character === '{' && paired.has(place)) {
      const alternatives = [index];
      leadsTo[place] = alternatives;
      around.push({ alternatives, commas: [] });
    } else if (character === ',' && inside !== undefined) {
      inside.alternatives.push(index);
      inside.commas.push(place);
    } else if (character === '}' && inside !== undefined) {
      for (const end of [...inside.commas, place]) {
        leadsTo[end] = [index];
      }
      around.pop();
    } else {
      takes[place] = pattern.charCodeAt(place);
    }
  }
  return { takes, leadsTo };
}

/** What a walk over an address found. */
export interface AddressWalk {
  /** Whether the address matches the pattern. */
  readonly matches: boolean;
  /** How often the walk looked at a place of the pattern, or from one to another it leads to. */
  readonly steps: number;
}

/**
 * Compiles an address pattern.
 *
 * @returns a function that walks over an address, as the browser reports it,
 *   and says whether it matches and in how many steps that was found.
 */
export function addressWalker(glob: string): (url: string) => AddressWalk {
  const onAnyOrigin = glob.startsWith('/');
  const withScheme = WITH_SCHEME.test(glob);
  const afterAnySlash = !onAnyOrigin && !withScheme && !glob.startsWith('*');
  const withFragment = glob.includes('#');
  // The browser writes an address without a path with its slash.
  const { takes, leadsTo } = placesOf(ORIGIN_ONLY.test(glob) ? `${glob}/` : glob);

  return (url) => {
    if (url.length > MAX_URL_LENGTH) {
      return { matches: false, steps: 0 };
    }
    const fragment = withFragment ? -1 : url.indexOf('#');
    const end = fragment === -1 ? url.length : fragment;
    let at = 0;
    if (onAnyOrigin) {
      const origin = ORIGIN.exec(url);
      if (origin === null) {
        return { matches: false, steps: 0 };
      }
      at = origin[0].length;
    }

    /** Whether the walk is at each place, before this character of the address and before the next. */
    let here = new Uint8Array(takes.length);
    let next = new Uint8Array(takes.length);
    here[0] = 1;
    let steps = 0;
    for (;;) {
      const unit = at < end ? url.charCodeAt(at) : THE_END;
      let goesOn = false;
      for (let place = 0; place < takes.length; place += 1) {
        steps += 1;
        if (here[place] === 0) {
          continue;
        }
        const taken = takes[place];
        if (taken === unit) {
          next[place + 1] = 1;
          goesOn = true;
          continue;
        }
        if (taken === ANYTHING || (taken === ANYTHING_BUT_A_SLASH && unit !== SLASH)) {
          next[place] = 1;
          goesOn = true;
        }
        for (const further of leadsTo[place] ?? []) {
          steps += 1;
          here[further] = 1;
        }
      }
      if (at === end) {
        return { matches: here[takes.length - 1] === 1, steps };
      }
      if (afterAnySlash && unit === SLASH) {
        next[0] = 1;
      } else if (!goesOn && !afterAnySlash) {
        return { matches: false, steps };
      }
      [here, next] = [next, here.fill(0)];
      at += 1;
    }
  };
}

/**
 * Compiles an address pattern.
 *
 * @returns a function that says whether an address, as the browser reports it, matches.
 */
export function urlMatcher(glob: string): (url: string) => boolean {
  const walk = addressWalker(glob);
  return (url) => walk(url).matches;
}
