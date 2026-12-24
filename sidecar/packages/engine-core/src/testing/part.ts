import type { TestAPI } from 'vitest';

/** What of `it` takes arguments of its own and returns the function that defines the test. */
const FACTORIES: ReadonlySet<PropertyKey> = new Set(['each', 'for', 'runIf', 'skipIf']);

/** What defines a suite: its tests, and the groups they are in. */
export interface Definers {
  readonly it: TestAPI;
  readonly describe: (name: string, define: () => void) => void;
}

/**
 * `it` and `describe` for one part of a suite whose tests are split over
 * several runs of the same file: of every `count` tests in a row, part
 * `index/count` defines the one at its index and passes over the others, so
 * the parts together define every test once, whatever is added. Without a
 * part, every test.
 *
 * The tests go round by their place in the file because neighbours take
 * about as long as each other, so the parts end at about the same time. An
 * `it.each` is one place: all its cases are in one part.
 *
 * A group none of whose tests is the part's is left out: vitest fails a
 * group without a test. What a group defines is noted down first for that,
 * so a hook set within one would be the suite's around it.
 */
export function testsOfPart(all: Definers, part: string | undefined): Definers {
  if (part === undefined || part === '') {
    return all;
  }
  const [index = NaN, count = NaN] = part.split('/').map(Number);
  if (!Number.isInteger(index) || !Number.isInteger(count) || index < 1 || index > count) {
    throw new TypeError(`a part is named index/count, 1/2 for one: ${part}`);
  }
  let seen = 0;
  /** What the group being gone through defines of this part; `null` outside every group. */
  let group: (() => void)[] | null = null;
  const define = (one: () => void): void => {
    if (group === null) {
      one();
    } else {
      group.push(one);
    }
  };
  const onTurn =
    (test: (...args: unknown[]) => unknown) =>
    (...args: unknown[]): void => {
      if (seen++ % count === index - 1) {
        define(() => {
          test(...args);
        });
      }
    };
  const describe: Definers['describe'] = (name, body) => {
    const around = group;
    const own: (() => void)[] = [];
    group = own;
    try {
      body();
    } finally {
      group = around;
    }
    if (own.length > 0) {
      define(() => {
        all.describe(name, () => {
          for (const one of own) {
            one();
          }
        });
      });
    }
  };
  const it = new Proxy(all.it, {
    apply: (target, self, args) => {
      onTurn((...given) => Reflect.apply(target, self, given) as unknown)(...(args as unknown[]));
    },
    get: (target, key) => {
      const value = Reflect.get(target, key) as unknown;
      if (typeof value !== 'function') {
        return value;
      }
      const call = (...args: unknown[]) => Reflect.apply(value, target, args) as unknown;
      return FACTORIES.has(key)
        ? (...args: unknown[]) => onTurn(call(...args) as (...given: unknown[]) => unknown)
        : onTurn(call);
    },
  });
  return { it, describe };
}
