import { describe, expect, it } from 'vitest';

import { NEAR_OPTIONS, wayTo, type OptionList } from './select.js';

/** The way from the option at `from` to the one that says `words`; the keys as one word. */
function way(
  offered: readonly string[],
  from: number,
  words: string,
  {
    others = [],
    types = () => true,
  }: { others?: readonly string[]; types?: (character: string) => boolean } = {},
): [string, number] {
  const wanted = offered.indexOf(words);
  const list: OptionList = { offered, wanted, others };
  const { keys, steps } = wayTo({ steps: wanted - from, list }, types);
  return [keys.join(''), steps];
}

const numbered = (count: number, first: number, before = '') =>
  Array.from({ length: count }, (_, nth) => `${before}${String(first + nth)}`);

describe('the way to an option of an open list (F698)', () => {
  const years = numbered(240, 1790);

  it('is the arrow keys alone where nobody read the list: the option is near', () => {
    expect(wayTo({ steps: -NEAR_OPTIONS }, () => true)).toEqual({ keys: [], steps: -NEAR_OPTIONS });
  });

  it('is the start that no other option has', () => {
    expect(way(years, 0, '2027')).toEqual(['2027', 0]);
    expect(way(years, 239, '1801')).toEqual(['1801', 0]);
    const towns = [...numbered(100, 1, 'Town '), 'Vienna', 'Graz'];
    expect(way(towns, 0, 'Vienna')).toEqual(['v', 0]);
  });

  it('goes by an option beside it where others begin with all of its words', () => {
    const items = numbered(240, 1, 'Item ');
    // `Item 20` is how `Item 200` begins, `Item 25` is how nothing else does.
    expect(way(items, 150, 'Item 20')).toEqual(['item 25', -5]);
    expect(way(items, 0, 'Item 200')).toEqual(['item 200', 0]);
  });

  it('begins at an end of the list where no start is of one option alone', () => {
    const same = [...numbered(100, 0).map(() => 'the same'), 'last but one', 'the same'];
    const list = { offered: same, wanted: 98, others: ['last but two'] };
    expect(wayTo({ steps: 98, list }, () => false)).toEqual({ keys: ['End'], steps: -3 });
    expect(wayTo({ steps: -60, list: { ...list, wanted: 2 } }, () => false)).toEqual({
      keys: ['Home'],
      steps: 2,
    });
  });

  it('takes for the same what either browser does: accents, ligatures, options that are off', () => {
    const more = numbered(40, 1, 'Z');
    // Chrome finds Österreich by an `o`, Firefox does not.
    expect(way([...more, 'Oman', 'Österreich'], 0, 'Oman')).toEqual(['om', 0]);
    expect(way([...more, 'Łodz', 'Lodz'], 0, 'Lodz')).toEqual(['z40', 2]);
    expect(way([...more, 'Straße 1', 'Strasse 2', 'x'], 0, 'Strasse 2')).toEqual(['strasse 2', 0]);
    expect(way([...more, 'Paris', 'x'], 0, 'Paris', { others: ['Palma'] })).toEqual(['par', 0]);
  });

  it('types no letter again and again, which goes from one option to the next', () => {
    const more = numbered(40, 1, 'Z');
    expect(way([...more, '11', '12', 'x', 'y'], 0, '11')).toEqual(['12', -1]);
    expect(way([...more, '112', '12', '1'], 0, '112')).toEqual(['112', 0]);
  });

  it('types only what the keyboard has a key for', () => {
    const more = numbered(40, 1, 'Z');
    const plain = (character: string) => /^[a-z0-9 ]$/.test(character);
    const lands = [...more, 'Ägypten', 'Belgien', 'Chile', 'Dänemark'];
    expect(way(lands, 0, 'Ägypten')).toEqual(['ä', 0]);
    expect(way(lands, 0, 'Ägypten', { types: plain })).toEqual(['b', -1]);
    expect(way(lands, 0, 'Dänemark', { types: plain })).toEqual(['d', 0]);
  });
});
