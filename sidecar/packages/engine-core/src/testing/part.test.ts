import { describe, expect, it, type TestAPI } from 'vitest';

import { testsOfPart, type Definers } from './part.js';

/** A stand-in for vitest's `it` and `describe` that writes down what it is given, a group as `name(` and `)`. */
function recorder() {
  const names: string[] = [];
  const define = (name: string) => void names.push(name);
  const it = Object.assign((name: string) => void names.push(name), {
    only: define,
    skipIf: () => define,
    each: (cases: readonly unknown[]) => (name: string) => {
      cases.forEach((value) => names.push(`${name} ${String(value)}`));
    },
  });
  const describe = (name: string, body: () => void) => {
    names.push(`${name}(`);
    body();
    names.push(')');
  };
  return { names, api: { it: it as unknown as TestAPI, describe } };
}

function suite({ it: test }: Definers) {
  test('a', () => undefined);
  test.skipIf(false)('b', () => undefined);
  test.each([1, 2])('c', () => undefined);
  test('d', () => undefined);
  test.only('e', () => undefined);
}

const definedIn = (part: string | undefined, define = suite) => {
  const { names, api } = recorder();
  define(testsOfPart(api, part));
  return names;
};

describe('the parts of a suite', () => {
  it('define every test once between them, each of them in turn', () => {
    expect(definedIn('1/2')).toEqual(['a', 'c 1', 'c 2', 'e']);
    expect(definedIn('2/2')).toEqual(['b', 'd']);
    for (const count of [1, 2, 3, 7]) {
      const all = Array.from({ length: count }, (_, at) =>
        definedIn(`${String(at + 1)}/${String(count)}`),
      ).flat();
      expect(all.toSorted()).toEqual(definedIn(undefined));
    }
  });

  it('have a group only where one of its tests is theirs: vitest fails one without a test', () => {
    const grouped = ({ it: test, describe: group }: Definers) => {
      group('all', () => {
        test('a', () => undefined);
        group('two', () => {
          test('b', () => undefined);
          test('c', () => undefined);
        });
        group('outer', () => {
          group('inner', () => {
            test('d', () => undefined);
          });
        });
        test('e', () => undefined);
      });
    };
    expect(definedIn('1/3', grouped)).toEqual([
      'all(',
      'a',
      'outer(',
      'inner(',
      'd',
      ')',
      ')',
      ')',
    ]);
    expect(definedIn('2/3', grouped)).toEqual(['all(', 'two(', 'b', ')', 'e', ')']);
    expect(definedIn('3/3', grouped)).toEqual(['all(', 'two(', 'c', ')', ')']);
    expect(definedIn('6/6', grouped)).toEqual([]);
  });

  it('are all of it where no part is named', () => {
    expect(definedIn(undefined)).toEqual(['a', 'b', 'c 1', 'c 2', 'd', 'e']);
    expect(definedIn('')).toEqual(definedIn(undefined));
  });

  it.each(['0/2', '3/2', '1', 'one/2', '1.5/2'])('are never %s', (part) => {
    expect(() => definedIn(part)).toThrow('a part is named index/count');
  });
});
