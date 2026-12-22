import vm from 'node:vm';

import { MAX_CONSOLE_TEXT_LENGTH, MAX_TITLE_LENGTH, MAX_URL_LENGTH } from '@kage/contract';
import { describe, expect, it } from 'vitest';

import { truncateText } from './capture.js';
import { ConsoleLog } from './console-log.js';
import {
  ADDRESS_LIMIT,
  READ_TITLE,
  STORAGE_AREA_LIMIT,
  documentExpression,
  keptText,
  readDocument,
  type DocumentPart,
} from './page-text.js';
import {
  READ_ADDRESS,
  READ_DOCUMENT_URI,
  READ_LINKS,
  READ_ROWS,
  READ_SHOWN,
  READ_STORAGE,
  READ_TAB,
  READ_TEXT,
  publishedExpression,
} from './session.js';

/** Evaluates a read as a browser does, against a document of the test's. */
// eslint-disable-next-line @typescript-eslint/no-unnecessary-type-parameters -- as the driver's own `evaluate`
const read = <T>(expression: string, world: Record<string, unknown>): T => {
  const value: unknown = vm.runInNewContext(expression, { TextEncoder, ...world });
  return (value === undefined ? value : JSON.parse(JSON.stringify(value))) as T;
};

const SMILE = '\u{1F600}';

describe('the title', () => {
  const titleOf = (title: unknown) => read<string>(READ_TITLE, { document: { title } });

  it('is read whole up to 8192 characters, and its first 8192 when it is longer', () => {
    expect(MAX_TITLE_LENGTH).toBe(8192);
    expect(titleOf('A page')).toBe('A page');
    expect(titleOf('')).toBe('');
    expect(titleOf('t'.repeat(8192))).toBe('t'.repeat(8192));
    expect(titleOf('t'.repeat(8193))).toBe('t'.repeat(8192));
    expect(titleOf('é'.repeat(20_000))).toBe('é'.repeat(8192));
  });

  it('ends at a whole character', () => {
    expect(titleOf('t'.repeat(8190) + SMILE)).toBe('t'.repeat(8190) + SMILE);
    expect(titleOf('t'.repeat(8190) + SMILE + 'more')).toBe('t'.repeat(8190) + SMILE);
    expect(titleOf('t'.repeat(8191) + SMILE)).toBe('t'.repeat(8191));
    // Half a pair the page wrote itself is written as JSON can carry it.
    expect(titleOf('a\ud83db')).toBe('a\ufffdb');
  });

  it('is empty where an element of the page stands in its place', () => {
    expect(titleOf({ tagName: 'IMG' })).toBe('');
  });
});

describe('the document', () => {
  /** A page whose world stays from one evaluation to the next, and has no timers. */
  const pageOf = (outerHTML: string, doctype: object | null = null) => {
    const page = {
      asked: 0,
      world: {} as vm.Context,
      open: (html: string) => {
        page.world = vm.createContext({
          TextEncoder,
          document: { doctype, documentElement: { outerHTML: html } },
          XMLSerializer: class {
            serializeToString = () => '<!DOCTYPE html>';
          },
        });
      },
      /** What reads keep in the world of the page. */
      kept: () => Object.keys(page.world).filter((name) => /^k[0-9a-f]{24}$/.test(name)),
      evaluate: <T>(expression: string): Promise<T> => {
        page.asked += 1;
        return Promise.resolve(vm.runInContext(expression, page.world) as T);
      },
    };
    page.open(outerHTML);
    return page;
  };
  const documentOf = (html: string, maxBytes: number, length?: number) =>
    readDocument(pageOf(html).evaluate, maxBytes, undefined, length);

  const TEXTS = {
    ascii: 'abcdefghijklmnop',
    controls: '\u0001\u0002\n\u0003\t\u0004\u0005\u0006\u0007\u0008',
    'two bytes': 'aäbäcädäeäfä',
    'three bytes': '漢字漢字漢字漢字',
    pairs: `a${SMILE}${SMILE}b${SMILE}c${SMILE}`,
    'half pairs': 'a\ud83db\ude00c\ud83d',
  };

  it('gives what a cut of the whole document gives, at every limit and in parts of any length', async () => {
    for (const [name, text] of Object.entries(TEXTS)) {
      for (let limit = 1; limit <= 40; limit += 1) {
        for (const length of [undefined, 2, 3, 5]) {
          expect(
            truncateText(await documentOf(text, limit, length), limit),
            `${name} at ${limit} by ${length}`,
          ).toEqual(truncateText(text, limit));
        }
      }
    }
  });

  it('brings back little more than the limit', async () => {
    for (const text of ['a', '\u0001', 'ä', '漢', SMILE]) {
      const brought = Buffer.byteLength(await documentOf(text.repeat(50_000), 1000));
      expect(brought, text).toBeGreaterThan(1000);
      expect(brought, text).toBeLessThanOrEqual(1004);
    }
  });

  it('comes with one evaluation up to 8,000,000 characters, and keeps nothing in the page', async () => {
    const page = pageOf('d'.repeat(8_000_000));
    expect(await readDocument(page.evaluate, 10_000_000)).toHaveLength(8_000_000);
    expect(page.asked).toBe(1);
    expect(page.kept()).toEqual([]);
  });

  it('comes in parts of up to 8,000,000 characters above that, none of which splits a character', async () => {
    // The limit's default, and one part more than it takes.
    const page = pageOf('d'.repeat(7_999_999) + SMILE + 'd'.repeat(4_000_000));
    const sizes: number[] = [];
    const read = await readDocument(async <T>(expression: string) => {
      const part = await page.evaluate<T>(expression);
      sizes.push((part as DocumentPart).text.length);
      return part;
    }, 10_000_000);
    expect(sizes).toEqual([7_999_999, 2_000_003]);
    expect(read.slice(7_999_998, 8_000_002)).toBe(`d${SMILE}d`);
    expect(page.kept()).toEqual([]);
  });

  it('comes in thirteen parts at the largest limit a request can name', async () => {
    let asked = 0;
    // Counted only: the page's side of it is the test above.
    const read = await readDocument(<T>(expression: string) => {
      asked += 1;
      if (asked === 1) {
        expect(expression).toContain('new Uint8Array(100000004)');
      }
      const next = asked * 8_000_000;
      return Promise.resolve({ text: 'part ', next: next < 100_000_004 ? next : null } as T);
    }, 100_000_000);
    expect(asked).toBe(13);
    expect(read).toBe('part '.repeat(13));
  });

  it('is of one moment, and is read anew when the page went on to another between two parts', async () => {
    const page = pageOf('first document');
    let asked = 0;
    const changing =
      (change: () => void) =>
      async <T>(expression: string) => {
        const part = await page.evaluate<T>(expression);
        asked += 1;
        if (asked === 1) {
          change();
        }
        return part;
      };
    const rewritten = changing(() => {
      (page.world as { document: object }).document = {
        doctype: null,
        documentElement: { outerHTML: 'written over' },
      };
    });
    expect(await readDocument(rewritten, 1000, undefined, 6)).toBe('first document');

    asked = 0;
    page.open('first document');
    const gone = changing(() => {
      page.open('second document');
    });
    expect(await readDocument(gone, 1000, undefined, 6)).toBe('second document');

    // As Firefox's driver says it: the part that was under way fails.
    asked = 0;
    const failing = async <T>(expression: string) => {
      asked += 1;
      if (asked === 2) {
        page.open('third document');
        throw new Error('Execution context was destroyed');
      }
      return page.evaluate<T>(expression);
    };
    expect(await readDocument(failing, 1000, undefined, 6)).toBe('third document');

    // A document that goes away each time is given up.
    const never = async <T>(expression: string) => {
      const part = await page.evaluate<T>(expression);
      page.open('another document');
      return part;
    };
    await expect(readDocument(never, 1000, undefined, 6)).rejects.toThrow(/navigating/);
  });

  it('ends with its first evaluation when that fails, and is let go of when nobody asks on', async () => {
    const failing = () => Promise.reject(new Error('gone'));
    await expect(readDocument(failing, 1000)).rejects.toThrow('gone');

    const page = pageOf('a long document');
    const waiting = new AbortController();
    const cut = readDocument(
      async <T>(expression: string) => {
        const part = await page.evaluate<T>(expression);
        waiting.abort();
        return part;
      },
      1000,
      waiting.signal,
      6,
    );
    await expect(cut).rejects.toThrow(/nobody waits/);
    // The part that was under way, and the word that lets go of the rest.
    expect(page.asked).toBe(2);
    expect(page.kept()).toEqual([]);
  });

  it('is the doctype and the root element, or nothing', async () => {
    const page = pageOf('<html></html>', {});
    expect(await readDocument(page.evaluate, 100)).toBe('<!DOCTYPE html><html></html>');
    const empty = { doctype: null, documentElement: null };
    expect(read<DocumentPart>(documentExpression(100, 'k'), { document: empty })).toEqual({
      text: '',
      next: null,
    });
  });
});

describe('the other reads of a page', () => {
  it('bring back the first 200,000 characters of the visible text', () => {
    const document = { body: { innerText: 'w'.repeat(300_000) } };
    expect(read<string>(READ_TEXT, { document })).toHaveLength(200_000);
  });

  it('bring back addresses up to the longest one Chrome loads', () => {
    const long = 'https://a.test/' + 'p'.repeat(ADDRESS_LIMIT);
    const performance = {
      timeOrigin: 5,
      getEntriesByType: () => [{ name: long }],
    };
    expect(read<{ from: string }>(READ_SHOWN, { performance }).from).toHaveLength(ADDRESS_LIMIT);
    expect(read(READ_DOCUMENT_URI, { document: { documentURI: long } })).toHaveLength(
      ADDRESS_LIMIT,
    );
    expect(read(READ_ADDRESS, { location: { href: long } })).toHaveLength(ADDRESS_LIMIT);
    expect(read(READ_ADDRESS, { location: { href: 'https://a.test/' } })).toBe('https://a.test/');

    const entries = Array.from({ length: 70 }, (_, at) => ({
      url: at === 68 ? long : at === 67 ? `e67#${long}` : `e${at}`,
    }));
    const navigation = { entries: () => entries, currentEntry: { index: 69 } };
    const tab = read<{ listed: number; before: string[] }>(READ_TAB, {
      navigation,
      history: { length: 70 },
    });
    expect(tab).toMatchObject({ api: true, total: 70, listed: 70 });
    // The nearest ones, the oldest first.
    expect(tab.before).toHaveLength(64);
    expect(tab.before[0]).toBe('e5');
    // As they are compared: without a fragment, and by more than a request can name.
    expect(tab.before.at(-2)).toBe('e67');
    expect(tab.before.at(-1)).toHaveLength(128 * 1024);
  });

  it('bring back a table by its first cells, each up to its length, and all up to a million characters', () => {
    const cell = (innerText: unknown, className: unknown) => ({ innerText, className });
    const rowOf = (cells: object[]) => ({ querySelectorAll: () => cells });
    const rows = (all: object[]) =>
      read<{ cells: string[]; classes: string[] }[]>(READ_ROWS, {
        document: { querySelectorAll: () => all },
      });
    expect(rows([rowOf([cell('User Agent', ''), cell('Chrome', 'passed')])])).toEqual([
      { cells: ['User Agent', 'Chrome'], classes: ['', 'passed'] },
    ]);
    // An SVG element has no text of this kind, and an object for its class.
    expect(rows([rowOf([cell(undefined, { baseVal: 'x' })])])).toEqual([
      { cells: [''], classes: [''] },
    ]);
    const long = rows([
      rowOf(Array.from({ length: 50 }, () => cell('t'.repeat(5000), 'c'.repeat(5000)))),
    ]);
    expect(long[0]?.cells).toHaveLength(32);
    expect(long[0]?.cells[0]).toHaveLength(1000);
    expect(long[0]?.classes[0]).toHaveLength(200);
    const many = rows(
      Array.from({ length: 3000 }, () => rowOf([cell('t'.repeat(1000), 'c'.repeat(200))])),
    );
    expect(many).toHaveLength(2000);
    const characters = many.flatMap((row) => [...row.cells, ...row.classes]).join('');
    expect(characters).toHaveLength(1_000_000);
  });

  it('bring back a published report up to a million characters, and none without its element', () => {
    const publishedBy = (element: object | null) =>
      read<string | null>(publishedExpression('#report'), {
        document: {
          querySelector: (selector: string) => (selector === '#report' ? element : null),
        },
      });
    expect(publishedBy(null)).toBeNull();
    expect(publishedBy({ textContent: '{"a":1}' })).toBe('{"a":1}');
    expect(publishedBy({ textContent: 'r'.repeat(1_500_000) })).toHaveLength(1_000_000);
  });

  it('bring back a storage area whole, or none of it when it is larger than a browser keeps', () => {
    const storageOf = (values: Record<string, string>) =>
      Object.defineProperty({ ...values }, 'getItem', {
        value: (name: string) => values[name] ?? null,
      });
    const areas = (local: Record<string, string>) =>
      read(READ_STORAGE, {
        localStorage: storageOf(local),
        sessionStorage: storageOf({ step: '2' }),
      });
    expect(areas({ theme: 'dark', empty: '' })).toEqual({
      local: [
        { name: 'theme', value: 'dark' },
        { name: 'empty', value: '' },
      ],
      session: [{ name: 'step', value: '2' }],
    });
    const full = areas({ a: 'v'.repeat(STORAGE_AREA_LIMIT - 1) }) as { local: { value: string }[] };
    expect(full.local[0]?.value).toHaveLength(STORAGE_AREA_LIMIT - 1);
    expect(() => areas({ a: 'v'.repeat(STORAGE_AREA_LIMIT) })).toThrow(
      /larger than a browser keeps/,
    );
    const many = (count: number) =>
      Object.fromEntries(Array.from({ length: count }, (_, at) => [`k${String(at)}`, '']));
    expect((areas(many(200_000)) as { local: object[] }).local).toHaveLength(200_000);
    expect(() => areas(many(200_001))).toThrow(/larger than a browser keeps/);
  });

  it('bring back links by their first 200 characters of text and 16 words of rel', () => {
    const anchor = {
      href: 'https://a.test/',
      textContent: 'l'.repeat(199) + SMILE,
      getAttribute: () => Array.from({ length: 20 }, () => 'r'.repeat(100)).join(' '),
      closest: () => null,
      getClientRects: () => [],
      checkVisibility: () => false,
    };
    const document = {
      baseURI: 'https://a.test/',
      documentElement: { clientWidth: 0, clientHeight: 0 },
      querySelectorAll: () => [anchor],
    };
    const { links } = read<{ links: { text: string; rel: string[] }[] }>(READ_LINKS, {
      document,
      URL,
      getComputedStyle: () => ({ direction: 'ltr', visibility: 'hidden' }),
    });
    expect(links[0]?.text).toBe('l'.repeat(199));
    expect(links[0]?.rel).toEqual(Array.from({ length: 16 }, () => 'r'.repeat(64)));

    // Up to 8,000,000 characters of all of them, which the result says.
    anchor.href = 'https://a.test/'.padEnd(8000, 'p');
    document.querySelectorAll = () => Array.from({ length: 1000 }, () => anchor);
    const long = read<{ links: object[]; truncated: boolean }>(READ_LINKS, {
      document,
      URL,
      getComputedStyle: () => ({ direction: 'ltr', visibility: 'hidden' }),
    });
    expect(long.links).toHaveLength(Math.floor(8_000_000 / (8000 + 199 + 16 * 64)));
    expect(long.truncated).toBe(true);
  });
});

describe('what a browser reports by itself', () => {
  const entry = (text: string, url: string | null = null) =>
    ({ level: 'info', source: 'console-api', text, url }) as const;

  it('is kept by its first characters, which end at a whole one', () => {
    expect(keptText('short', 5)).toBe('short');
    expect(keptText('shorter', 5)).toBe('short');
    expect(keptText(`shor${SMILE}`, 5)).toBe('shor');
    const log = new ConsoleLog();
    log.add(entry('m'.repeat(20_000), 'u'.repeat(20_000)));
    log.add(entry('short', 'https://a.test/'));
    expect(MAX_CONSOLE_TEXT_LENGTH).toBe(8192);
    expect(log.since(0)).toEqual([
      entry('m'.repeat(MAX_CONSOLE_TEXT_LENGTH), 'u'.repeat(MAX_URL_LENGTH)),
      entry('short', 'https://a.test/'),
    ]);
  });

  it('is kept by its newest entries: 4000 at most, of 8,000,000 characters together; marks stay true', () => {
    const many = new ConsoleLog();
    for (let at = 0; at < 4001; at += 1) {
      many.add(entry(String(at)));
    }
    expect(many.since(0)).toHaveLength(2000);
    expect(many.mark()).toBe(4001);

    const large = new ConsoleLog();
    for (let at = 0; at < 2000; at += 1) {
      large.add(entry(String(at).padEnd(MAX_CONSOLE_TEXT_LENGTH)));
    }
    const kept = large.since(0);
    expect(kept.reduce((sum, { text }) => sum + text.length, 0)).toBeLessThanOrEqual(8_000_000);
    expect(kept.length).toBeGreaterThan(400);
    expect(kept.at(-1)?.text.trim()).toBe('1999');
    expect(large.mark()).toBe(2000);
    expect(large.since(1999)).toHaveLength(1);
  });
});
