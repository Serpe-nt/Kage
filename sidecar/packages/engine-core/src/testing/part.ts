import type { TestAPI } from 'vitest';

/** What of `it` takes arguments of its own and returns the function that defines the test. */
const FACTORIES: ReadonlySet<PropertyKey> = new Set(['each', 'for', 'runIf', 'skipIf']);

/**
 * `it` for one part of a suite whose tests are split over several runs of
 * the same file: of every `count` tests in a row, part `index/count` defines
 * the one at its index and passes over the others, so the parts together
 * define every test once, whatever is added. Without a part, every test.
 *
 * The tests go round by their place in the file because neighbours take
 * about as long as each other, so the parts end at about the same time. An
 * `it.each` is one place: all its cases are in one part.
 */
export function testsOfPart(it: TestAPI, part: string | undefined): TestAPI {
  if (part === undefined || part === '') {
    return it;
  }
  const [index = NaN, count = NaN] = part.split('/').map(Number);
  if (!Number.isInteger(index) || !Number.isInteger(count) || index < 1 || index > count) {
    throw new TypeError(`a part is named index/count, 1/2 for one: ${part}`);
  }
  let seen = 0;
  const onTurn =
    (define: (...args: unknown[]) => unknown) =>
    (...args: unknown[]): unknown =>
      seen++ % count === index - 1 ? define(...args) : undefined;
  return new Proxy(it, {
    apply: (target, self, args) =>
      onTurn((...given) => Reflect.apply(target, self, given) as unknown)(...(args as unknown[])),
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
}
