/**
 * Whose print a PDF is and what a page's own print is to the page (F445), and
 * the paper of both (F340), in one tree of the sources and with its own
 * browser. Copied beside the engine's sources by run.sh, into this commit's
 * and into an earlier one's: what the two take differently is not typed here.
 *
 * MEASURE_OUT the file, MEASURE_LABEL what each row is called, MEASURE_WHAT
 * `page`, `windows`, `together` or `paper`, MEASURE_NUMBER how many rounds.
 */
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync } from 'node:fs';
import { mkdtemp, readFile, readdir } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { promisify } from 'node:util';
import { constants, inflateSync } from 'node:zlib';

import {
  ArtifactWriter,
  silentLog,
  type EngineContext,
  type FingerprintDocument,
} from '@kage/engine-core';
import { startTestProxy } from '@kage/engine-core/testing';
import type { Page } from 'playwright-core';
import { afterAll, beforeAll, it } from 'vitest';

import { createEngine } from './index.js';

const {
  MEASURE_OUT = '',
  MEASURE_LABEL = '',
  MEASURE_WHAT = '',
  MEASURE_NUMBER = '1',
} = process.env;
const ROUNDS = Number(MEASURE_NUMBER);
const run = promisify(execFile);

/**
 * A page with `asked` pages for the shortcut's print and nine for its own,
 * which writes down what it hears of both. `?does`: `echo` prints itself just
 * after the shortcut, `slow` as it loads, with an image that takes its time.
 *
 * The driver reads a page from a world of its own, where the page's names are
 * not: what the page is to do is written into its document (`data-does`),
 * and what it found is read there.
 */
const page = (asked: string, title: string, does: string) => `<!doctype html><meta charset=utf-8>
<title>${title}</title><style>.p{break-after:page}</style>${
  does === 'slow' ? '<style>@media print { h1 { background-image: url(/image) } }</style>' : ''
}<h1>print</h1><dialog id=modal>a dialog of the page</dialog><div id=d></div><script>
let own = 0;
const heard = [];
const look = () => [document.hasFocus(), document.visibilityState, screen.width, screen.height, innerWidth, innerHeight, outerWidth, outerHeight, devicePixelRatio];
const tell = (name, value) => { document.body.dataset[name] = JSON.stringify(value); };
const note = (what) => { heard.push([what, ...look()]); tell('heard', heard); };
const fill = (n) => { document.getElementById('d').innerHTML = '<div class=p><p>lorem ipsum</div>'.repeat(n); };
addEventListener('beforeprint', () => { note('beforeprint'); fill(own || ${asked}); });
addEventListener('afterprint', () => note('afterprint'));
for (const type of ['blur', 'focus', 'resize', 'error']) addEventListener(type, (event) => { if (event.target === window) note(type); }, true);
document.addEventListener('visibilitychange', () => note('visibilitychange'));
const text = () => {
  const has = (name) => { try { return (0, eval)(name); } catch { return undefined; } };
  const told = [];
  for (const name of ['PrintUtils', 'PrintPreviewListener']) {
    const value = has(name);
    told.push(name + ' ' + typeof value);
    if (value === undefined || value === null) continue;
    for (const key of Object.getOwnPropertyNames(value)) {
      const each = Object.getOwnPropertyDescriptor(value, key);
      told.push(key + ' ' + String(each.value ?? each.get ?? ''));
    }
  }
  return told.join('\\n') + '\\n' + window.print.toString();
};
const script = () => {
  const element = document.createElement('script');
  element.src = 'chrome://browser/content/printUtils.js';
  element.onload = () => tell('text', ['loaded', text()]);
  element.onerror = () => tell('text', ['refused', text()]);
  document.head.append(element);
};
const acts = {
  print: () => { heard.length = 0; setTimeout(call, 0); },
  modal: () => modal.showModal(),
  alert: () => setTimeout(() => alert('a message'), 0),
  look: () => tell('look', look()),
  script,
  opens: (url, features) => { document.querySelector('h1').onclick = () => { open(url, '_blank', features); }; },
};
new MutationObserver(() => {
  const [name, ...rest] = JSON.parse(document.body.dataset.does);
  acts[name](...rest);
}).observe(document.body, { attributeFilter: ['data-does'] });
const call = () => { own = 9; note('call'); const answer = window.print(); note('returned ' + String(answer)); own = 0; document.body.dataset.printed = ''; };
${does === 'slow' ? 'setTimeout(call, 300);' : ''}
${does === 'echo' ? "let once = false; addEventListener('beforeprint', () => { if (!own && !once) { once = true; setTimeout(call, 1); } });" : ''}
</script>`;

/** The objects of a PDF as text, as Firefox writes one: they are in deflated streams. */
function objectsOf(data: Buffer): string {
  const raw = data.toString('latin1');
  const streams = [...raw.matchAll(/stream\r?\n/g)].map((found) => {
    try {
      return inflateSync(data.subarray(found.index + found[0].length), {
        finishFlush: constants.Z_SYNC_FLUSH,
      }).toString('latin1');
    } catch {
      return '';
    }
  });
  return raw + streams.join('');
}
const pagesOf = (data: Buffer) => objectsOf(data).match(/\/Type\s*\/Page[^s]/g)?.length ?? 0;
const sizesOf = (data: Buffer) => [
  ...new Set(
    [...objectsOf(data).matchAll(/\/MediaBox\s*\[\s*0 0 ([\d.]+) ([\d.]+)/g)].map(
      ([, width, height]) => `${Number(width).toFixed()}x${Number(height).toFixed()}`,
    ),
  ),
];

const say = (row: object) => {
  appendFileSync(MEASURE_OUT, `${JSON.stringify({ label: MEASURE_LABEL, ...row })}\n`);
};
/** Runs a case and says what it came to: one that failed says so, and the next goes on. */
const measured = async (name: string, act: () => Promise<object>) => {
  try {
    say({ run: name, ...(await act()) });
  } catch (error) {
    say({ run: name, said: { failed: String(error).split('\n')[0] } });
  }
};

let server: Server;
let proxy: Awaited<ReturnType<typeof startTestProxy>>;
let engine: Awaited<ReturnType<typeof createEngine>>;
let root = '';
let opened = 0;

beforeAll(async () => {
  server = createServer((request, response) => {
    const url = new URL(request.url ?? '/', 'http://x');
    if (url.pathname === '/image') {
      setTimeout(() => {
        response.writeHead(200, { 'content-type': 'image/svg+xml', 'cache-control': 'no-store' });
        response.end('<svg xmlns="http://www.w3.org/2000/svg" width="3" height="3"/>');
      }, 2_000);
      return;
    }
    const asked = /^\/(\d)$/.exec(url.pathname)?.[1];
    response.writeHead(asked === undefined ? 404 : 200, { 'content-type': 'text/html' });
    response.end(
      asked === undefined
        ? ''
        : page(asked, url.searchParams.get('title') ?? 'print', url.searchParams.get('does') ?? ''),
    );
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  proxy = await startTestProxy({ httpPort: (server.address() as AddressInfo).port });
  root = await mkdtemp(path.join(tmpdir(), 'kage-measure-'));
  engine = await createEngine({
    personasDir: path.join(root, 'personas'),
    allowCrossOsClaims: true,
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
  } as never);
}, 120_000);

afterAll(async () => {
  await engine.close();
  await proxy.stop();
  server.closeAllConnections();
  server.close();
}, 120_000);

const personaOf = async (os: string, languages: readonly string[]) =>
  (
    await engine.generatePersona({
      seed: 'ab'.repeat(32),
      claimed_os: os,
      languages,
      generator: 'camoufox-js',
      screen: { max_width: 1920, max_height: 1080 },
    } as never)
  ).fingerprint as FingerprintDocument;

interface Opened {
  readonly context: EngineContext;
  readonly page: Page;
  readonly printDir: string;
  readonly display: string;
  readonly fingerprint: FingerprintDocument;
}
async function withContext<T>(
  act: (opened: Opened) => Promise<T>,
  os = 'windows',
  languages: readonly string[] = ['de-DE', 'de', 'en'],
): Promise<T> {
  opened += 1;
  const nth = opened;
  const fingerprint = await personaOf(os, languages);
  const context = await engine.openContext({
    persona_id: `0199c1f2-6b7a-7c3e-9d41-${String(nth).padStart(12, '0')}`,
    fingerprint,
    proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
    locale: languages[0],
    languages,
    timezone: 'Europe/Berlin',
    geolocation: null,
    screen: fingerprint.native.screen,
    profile_dir: `personas/p${String(nth)}`,
  } as never);
  try {
    const { parts } = context as unknown as { parts: { printDir: string; display: string } };
    return await act({
      context,
      page: (context as unknown as { page: Page }).page,
      printDir: parts.printDir,
      display: parts.display,
      fingerprint,
    });
  } finally {
    await context.close();
  }
}

/** Waits until `done` says so, for a time. */
const until = async (done: () => Promise<boolean>, ms = 15_000) => {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await done()) {
      return true;
    }
    await sleep(100);
  }
  return false;
};
const at = (pages: number, asks = '') => `http://print.localhost/${String(pages)}?${asks}`;

/** The prints a browser has made, each by the kind of its name and with its pages; the tab's number differs from run to run. */
const printsIn = async (directory: string) => {
  const files = (await readdir(directory)).filter((name) => name.endsWith('.pdf'));
  const all = await Promise.all(
    files.map(async (name) => {
      const data = await readFile(path.join(directory, name));
      return [name.replace(/\d+/, 'N'), pagesOf(data), ...sizesOf(data)] as const;
    }),
  );
  return all.toSorted();
};
/** Waits for the first print that is complete. */
const printed = (directory: string) =>
  until(async () => {
    const prints = await printsIn(directory);
    return prints.length > 0 && prints.every(([, pages]) => pages > 0);
  });
/** Has the page do one of its `acts`. */
const has = async (page: Page, ...what: readonly string[]) => {
  await page.evaluate(`void (document.body.dataset.does = ${JSON.stringify(JSON.stringify(what))})`);
};
/** What the page wrote down under a name. */
const told = async <T>(page: Page, name: string): Promise<T> => {
  await page.waitForSelector(`body[data-${name}]`, { timeout: 15_000 });
  return JSON.parse((await page.getAttribute('body', `data-${name}`)) ?? 'null') as T;
};
const heardIn = (page: Page) => told<unknown[]>(page, 'heard');
const printsItself = async (page: Page, printDir: string) => {
  await has(page, 'print');
  await page.waitForSelector('body[data-printed]', { timeout: 15_000 });
  await printed(printDir);
  await sleep(500);
};

it.runIf(MEASURE_WHAT === 'page')(
  'says what a page reads of the browser’s own script, and hears of a print of its own',
  async () => {
    for (let round = 1; round <= ROUNDS; round += 1) {
      await measured(`script.text.page.${String(round)}`, () =>
        withContext(async ({ page }) => {
          await page.goto(at(4));
          await has(page, 'script');
          const [loaded, text] = await told<[string, string]>(page, 'text');
          return {
            said: {
              loaded,
              length: text.length,
              sha256: createHash('sha256').update(text).digest('hex'),
            },
          };
        }),
      );
      for (const how of ['alone', 'modal', 'alert']) {
        await measured(`own.print.${how}.${String(round)}`, () =>
          withContext(async ({ page, printDir }) => {
            await page.goto(at(4));
            let closes = () => Promise.resolve('there was none');
            if (how === 'modal') {
              await has(page, 'modal');
            }
            if (how === 'alert') {
              // A message of the browser's, open in another tab of it.
              const other = await page.context().newPage();
              await other.goto(at(3));
              const came = other.waitForEvent('dialog');
              await has(other, 'alert');
              const message = await came;
              closes = () =>
                message.dismiss().then(
                  () => 'was open',
                  () => 'was closed',
                );
              await page.bringToFront();
              await sleep(500);
            }
            await printsItself(page, printDir);
            return {
              said: {
                heard: await heardIn(page),
                prints: await printsIn(printDir),
                message: await closes(),
              },
            };
          }),
        );
      }
    }
  },
  900_000,
);

it.runIf(MEASURE_WHAT === 'windows')(
  'says where the shortcut prints, window by window',
  async () => {
    const press = async (display: string, title: string) => {
      const env = { ...process.env, DISPLAY: display };
      const { stdout } = await run(
        'xdotool',
        ['search', '--onlyvisible', '--name', `^${title}`],
        { env },
      );
      const window = stdout.trim().split('\n').at(-1) ?? '';
      await run('xdotool', ['windowraise', window, 'windowfocus', window], { env });
      await sleep(300);
      await run('xdotool', ['key', 'ctrl+p'], { env });
    };
    const opens = async (page: Page, pages: number, title: string, features: string) => {
      const came = page.context().waitForEvent('page');
      await has(page, 'opens', at(pages, `title=${title}`), features);
      await page.click('h1');
      const other = await came;
      await other.waitForLoadState('load');
      return other;
    };
    for (let round = 1; round <= ROUNDS; round += 1) {
      const cases: Readonly<
        Record<string, readonly [number, (page: Page) => Promise<Page>]>
      > = {
        first: [2, (page) => Promise.resolve(page)],
        tab: [
          3,
          async (page) => {
            const other = await page.context().newPage();
            await other.goto(at(3, 'title=tab'));
            return other;
          },
        ],
        popup: [4, (page) => opens(page, 4, 'popup', 'width=600,height=500')],
        noopener: [5, (page) => opens(page, 5, 'noopener', 'noopener,width=600,height=500')],
        later: [
          6,
          async (page) => {
            // The third window of this browser: one before it is gone, one is there.
            await (await opens(page, 7, 'gone', 'width=500,height=400')).close();
            await opens(page, 8, 'stays', 'width=500,height=400');
            return opens(page, 6, 'later', 'width=600,height=500');
          },
        ],
      };
      for (const [name, [pages, open]] of Object.entries(cases)) {
        await measured(`shortcut.window.${name}.${String(round)}`, () =>
          withContext(async ({ page, printDir, display }) => {
            await page.goto(at(2, 'title=first'));
            const target = await open(page);
            await target.bringToFront();
            await sleep(500);
            await press(display, name);
            const came = await printed(printDir);
            await sleep(500);
            return { said: { asked: pages, came, prints: await printsIn(printDir) } };
          }),
        );
      }
    }
  },
  900_000,
);

/** A PDF as a request asks for it: its pages, or why there is none. */
const captured = async (context: EngineContext, address: string, selector?: string) => {
  try {
    const result = await context.navigate(
      {
        url: address,
        wait: { until: 'load', extra_ms: 0, ...(selector === undefined ? {} : { selector }) },
        capture: { dom: false, raw: false, xhr: null, console: false, screenshot: null, pdf: {} },
      } as never,
      { artifacts: new ArtifactWriter(path.join(root, 'artifacts')), defaultArtifactPrefix: 'p' },
    );
    if (result.pdf === null) {
      const { capture_notes: notes } = result as unknown as {
        capture_notes?: readonly { kind: string }[];
      };
      return { error: result.error?.code ?? null, notes: notes?.map(({ kind }) => kind) ?? null };
    }
    const data = await readFile(path.join(root, 'artifacts', result.pdf.path));
    return { pages: pagesOf(data), sizes: sizesOf(data) };
  } catch (error) {
    return { thrown: (error as Error).name };
  }
};

it.runIf(MEASURE_WHAT === 'together')(
  'says whose print each PDF is, with two browsers that print at the same time and pages that print themselves',
  async () => {
    for (let round = 1; round <= ROUNDS; round += 1) {
      for (const does of ['nothing', 'echo', 'slow']) {
        await Promise.all(
          [3, 5].map((pages) =>
            measured(`together.${does}.asked${String(pages)}.${String(round)}`, () =>
              withContext(async ({ context }) => {
                const said: object[] = [];
                // The second in the same browser, after whatever the first one's page printed.
                for (const each of [pages, pages + 1]) {
                  said.push(await captured(context, at(each, `does=${does}`)));
                }
                return { said, worn: context.worn };
              }),
            ),
          ),
        );
      }
    }
  },
  900_000,
);

it.runIf(MEASURE_WHAT === 'paper')(
  'says the paper of a PDF and of a page’s own print, and what the page reads of its screen',
  async () => {
    for (let round = 1; round <= ROUNDS; round += 1) {
      for (const os of ['windows', 'macos', 'linux']) {
        for (const languages of [
          ['de-DE', 'de', 'en'],
          ['en-US', 'en'],
          ['fr-CA', 'fr', 'en'],
          ['en-GB', 'en'],
        ]) {
          const name = `${os}.${String(languages[0])}`;
          await measured(`${name}.paper.${String(round)}`, () =>
            withContext(
              async ({ context, page }) => ({
                said: { pdf: await captured(context, at(4)), worn: context.worn, title: await page.title() },
              }),
              os,
              languages,
            ),
          );
          await measured(`${name}.own.${String(round)}`, () =>
            withContext(
              async ({ page, printDir, fingerprint }) => {
                await page.goto(at(4));
                await printsItself(page, printDir);
                const { width, height } = fingerprint.native.screen;
                await has(page, 'look');
                return {
                  said: {
                    persona: [width, height],
                    screen: await told(page, 'look'),
                    heard: await heardIn(page),
                    prints: await printsIn(printDir),
                  },
                };
              },
              os,
              languages,
            ),
          );
        }
      }
    }
  },
  900_000,
);
