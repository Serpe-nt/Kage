/**
 * Key symbols of the X protocol, as far as typing text and pressing named
 * keys needs them.
 */

/** Key symbols of keys that have a name instead of a character, by `KeyboardEvent.key`. */
export const NAMED_KEYSYMS: Readonly<Record<string, number>> = {
  Backspace: 0xff08,
  Tab: 0xff09,
  Enter: 0xff0d,
  Escape: 0xff1b,
  Delete: 0xffff,
  Home: 0xff50,
  ArrowLeft: 0xff51,
  ArrowUp: 0xff52,
  ArrowRight: 0xff53,
  ArrowDown: 0xff54,
  PageUp: 0xff55,
  PageDown: 0xff56,
  End: 0xff57,
  Insert: 0xff63,
  F1: 0xffbe,
  F2: 0xffbf,
  F3: 0xffc0,
  F4: 0xffc1,
  F5: 0xffc2,
  F6: 0xffc3,
  F7: 0xffc4,
  F8: 0xffc5,
  F9: 0xffc6,
  F10: 0xffc7,
  F11: 0xffc8,
  F12: 0xffc9,
  Shift: 0xffe1,
  Control: 0xffe3,
  Alt: 0xffe9,
  AltGraph: 0xfe03,
  // A Mac's Command key, which only its display has.
  Meta: 0xffe7,
  ' ': 0x20,
};

/**
 * Dead keys, by the combining mark they put on the letter typed after
 * them: a person whose layout has no key for `é` types the dead key `´`
 * and then `e` (QA round three, browser-07). The name is the key's name
 * for the planner and the device; a page sees `Dead`.
 */
export const DEAD_KEYS: Readonly<
  Record<string, { readonly name: string; readonly keysym: number }>
> = Object.fromEntries(
  (
    [
      [0x300, 'grave', 0xfe50],
      [0x301, 'acute', 0xfe51],
      [0x302, 'circumflex', 0xfe52],
      [0x303, 'tilde', 0xfe53],
      [0x304, 'macron', 0xfe54],
      [0x306, 'breve', 0xfe55],
      [0x307, 'abovedot', 0xfe56],
      [0x308, 'diaeresis', 0xfe57],
      [0x30a, 'abovering', 0xfe58],
      [0x30b, 'doubleacute', 0xfe59],
      [0x30c, 'caron', 0xfe5a],
      [0x327, 'cedilla', 0xfe5b],
      [0x328, 'ogonek', 0xfe5c],
    ] as const
  ).map(([mark, name, keysym]) => [String.fromCodePoint(mark), { name: `Dead:${name}`, keysym }]),
);

/**
 * Accents that stand alone, by the combining mark of the dead key that
 * types them before the space bar: a person whose layout has the dead key
 * and no key for the accent itself (`^` and `` ` `` on the German layout)
 * types the dead key and then a space (F244). Only those whose dead key
 * and space make the accent itself in the display's compose table: the
 * acute's and the diaeresis's make `'` and `"` there.
 */
export const SPACING_ACCENTS: Readonly<Record<string, string>> = {
  '^': '\u0302',
  '`': '\u0300',
  '~': '\u0303',
};

/** The key symbol of a dead key by its name (`Dead:acute`), as `DEAD_KEYS` names them. */
export const DEAD_KEYSYMS: Readonly<Record<string, number>> = Object.fromEntries(
  Object.values(DEAD_KEYS).map((dead) => [dead.name, dead.keysym]),
);

/** `Shift_L`, the key that selects the second level of a key. */
export const KEYSYM_SHIFT = 0xffe1;
/** `ISO_Level3_Shift`, the AltGr key that selects the third level. */
export const KEYSYM_LEVEL3 = 0xfe03;
/** Key symbol of a Mac's Command key. */
export const KEYSYM_META = 0xffe7;

/**
 * Characters outside Latin-1 that keyboard layouts name with a symbol of
 * their own instead of the Unicode form.
 */
const LEGACY: Readonly<Record<string, number>> = {
  '€': 0x20ac,
  œ: 0x13bd,
  Œ: 0x13bc,
  Ÿ: 0x13be,
  // Latin-2, -3 and -4: the letter of byte `b` of ISO 8859-2, -3, -4 is
  // `0x100`, `0x200`, `0x300` plus `b`. The Polish, Czech, Romanian
  // and Baltic layouts name their letters so (`aogonek`, `lstroke`,
  // `abreve`): up to F244 only `š` and `ž` of them were known, and `ą`
  // on the Polish layout was typed with a dead key, `ł` on a lent key.
  Ą: 0x1a1,
  Ł: 0x1a3,
  Ľ: 0x1a5,
  Ś: 0x1a6,
  Š: 0x1a9,
  Ş: 0x1aa,
  Ť: 0x1ab,
  Ź: 0x1ac,
  Ž: 0x1ae,
  Ż: 0x1af,
  ą: 0x1b1,
  ł: 0x1b3,
  ľ: 0x1b5,
  ś: 0x1b6,
  š: 0x1b9,
  ş: 0x1ba,
  ť: 0x1bb,
  ź: 0x1bc,
  ž: 0x1be,
  ż: 0x1bf,
  Ŕ: 0x1c0,
  Ă: 0x1c3,
  Ĺ: 0x1c5,
  Ć: 0x1c6,
  Č: 0x1c8,
  Ę: 0x1ca,
  Ě: 0x1cc,
  Ď: 0x1cf,
  Đ: 0x1d0,
  Ń: 0x1d1,
  Ň: 0x1d2,
  Ő: 0x1d5,
  Ř: 0x1d8,
  Ů: 0x1d9,
  Ű: 0x1db,
  Ţ: 0x1de,
  ŕ: 0x1e0,
  ă: 0x1e3,
  ĺ: 0x1e5,
  ć: 0x1e6,
  č: 0x1e8,
  ę: 0x1ea,
  ě: 0x1ec,
  ď: 0x1ef,
  đ: 0x1f0,
  ń: 0x1f1,
  ň: 0x1f2,
  ő: 0x1f5,
  ř: 0x1f8,
  ů: 0x1f9,
  ű: 0x1fb,
  ţ: 0x1fe,
  Ħ: 0x2a1,
  Ĥ: 0x2a6,
  İ: 0x2a9,
  Ğ: 0x2ab,
  Ĵ: 0x2ac,
  ħ: 0x2b1,
  ĥ: 0x2b6,
  ı: 0x2b9,
  ğ: 0x2bb,
  ĵ: 0x2bc,
  Ċ: 0x2c5,
  Ĉ: 0x2c6,
  Ġ: 0x2d5,
  Ĝ: 0x2d8,
  Ŭ: 0x2dd,
  Ŝ: 0x2de,
  ċ: 0x2e5,
  ĉ: 0x2e6,
  ġ: 0x2f5,
  ĝ: 0x2f8,
  ŭ: 0x2fd,
  ŝ: 0x2fe,
  ĸ: 0x3a2,
  Ŗ: 0x3a3,
  Ĩ: 0x3a5,
  Ļ: 0x3a6,
  Ē: 0x3aa,
  Ģ: 0x3ab,
  Ŧ: 0x3ac,
  ŗ: 0x3b3,
  ĩ: 0x3b5,
  ļ: 0x3b6,
  ē: 0x3ba,
  ģ: 0x3bb,
  ŧ: 0x3bc,
  Ŋ: 0x3bd,
  ŋ: 0x3bf,
  Ā: 0x3c0,
  Į: 0x3c7,
  Ė: 0x3cc,
  Ī: 0x3cf,
  Ņ: 0x3d1,
  Ō: 0x3d2,
  Ķ: 0x3d3,
  Ų: 0x3d9,
  Ũ: 0x3dd,
  Ū: 0x3de,
  ā: 0x3e0,
  į: 0x3e7,
  ė: 0x3ec,
  ī: 0x3ef,
  ņ: 0x3f1,
  ō: 0x3f2,
  ķ: 0x3f3,
  ų: 0x3f9,
  ũ: 0x3fd,
  ū: 0x3fe,
};

/**
 * The key symbols that may stand for one character, most common first:
 * the Latin-1 symbol (equal to the code point), a legacy symbol, and the
 * Unicode form every code point has.
 */
export function keysymsOf(character: string): number[] {
  const codePoint = character.codePointAt(0);
  if (codePoint === undefined) {
    return [];
  }
  const candidates: number[] = [];
  if (codePoint === 0x0a || codePoint === 0x0d) {
    return [0xff0d];
  }
  if (codePoint === 0x09) {
    return [0xff09];
  }
  if ((codePoint >= 0x20 && codePoint <= 0x7e) || (codePoint >= 0xa0 && codePoint <= 0xff)) {
    candidates.push(codePoint);
  }
  const legacy = LEGACY[character];
  if (legacy !== undefined) {
    candidates.push(legacy);
  }
  if (codePoint >= 0x100) {
    candidates.push(0x01000000 + codePoint);
  }
  return candidates;
}

/**
 * The character a key symbol types: a Latin-1 symbol, a legacy one, or a
 * Unicode one; `null` for anything else (a dead key, a modifier, a named
 * key).
 */
export function characterOf(keysym: number): string | null {
  if ((keysym >= 0x20 && keysym <= 0x7e) || (keysym >= 0xa0 && keysym <= 0xff)) {
    return String.fromCodePoint(keysym);
  }
  if (keysym >= 0x01000100 && keysym <= 0x0110ffff) {
    return String.fromCodePoint(keysym - 0x01000000);
  }
  return Object.entries(LEGACY).find(([, legacy]) => legacy === keysym)?.[0] ?? null;
}

/** The key symbol a spare key is given to produce a character no key of the layout has. */
export function unicodeKeysym(character: string): number {
  const [first] = keysymsOf(character);
  return first ?? 0x20;
}
