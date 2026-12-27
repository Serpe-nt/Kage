/**
 * Whose print a PDF is, on the real Camoufox (F262, F445): a page's own
 * `window.print()` lands in a file of another name than the keys', however
 * long after the page that asked for it went. It needs the pinned Camoufox
 * build and Xvfb (`just setup-camoufox`) and a user that is not root.
 *
 * The pages come from names below `localhost`, always through the proxy:
 * there a page can be cross-origin isolated without TLS, and Firefox gives
 * the tab another process for it and for the page after it.
 */
import { EventEmitter, once } from 'node:events';
import { mkdtemp, readFile, readdir } from 'node:fs/promises';
import { createServer, type Server, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { constants, inflateSync } from 'node:zlib';

import type { CaptureOptions, FlowEvent } from '@kage/contract';
import {
  ArtifactWriter,
  PrintUnavailable,
  silentLog,
  type Engine,
  type EngineContext,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder, startTestProxy } from '@kage/engine-core/testing';
import type { Page } from 'playwright-core';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';

import type { FirefoxContext, FirefoxContextParts } from './context.js';
import { createEngine } from './index.js';
import { LISTEN_TO_PRINT } from './pdf-printer.js';
import { KEYS_FILE, PRINTED_FILE } from './print-dir.js';

/**
 * A page that shows `own` pages to the prints it asks for itself, if it
 * says no other number, and `asked` pages to any other, so that a PDF says whose it is.
 * Its frames are low: they stand on the first page, which must not run over onto another.
 *
 * @param script what it does once it is there; `call()` prints the page, `call(9)` with nine pages.
 */
function page(own: number, asked: number, script = '', body = ''): string {
  return `<!doctype html><meta charset=utf-8><title>print</title>
<style>.p{break-after:page} iframe{height:20px}</style><h1>print</h1>${body}<div id=d></div><script>
let own = 0;
const line = '<p>lorem ipsum dolor sit amet</p>'.repeat(20);
const fill = (n) => { document.getElementById('d').innerHTML = ('<div class=p>' + line + '</div>').repeat(n); };
addEventListener('beforeprint', () => fill(own || ${String(asked)}));
const call = (pages = ${String(own)}) => { own = pages; window.print(); own = 0; };
const stall = (ms) => { const end = performance.now() + ms; while (performance.now() < end); };
/** Once the page is printed for another, and before that print begins. */
const asPrinted = (act) => addEventListener('beforeprint', () => { if (!own) act(); });
${script}
</script>`;
}

/** Why the browser is replaced where the keys' print has no file yet. */
const AWAITED =
  'a print ended without its file, which Firefox may still write in place of the next one’s';

const FRAME = '<iframe src="/inner"></iframe>';

/** What makes a print load an image of its own, which answers after so many milliseconds, or once the test ends (`held`). */
const printImage = (after: string) =>
  `<style>@media print { h1 { background-image: url(/image?${after}) } }</style>`;

/** A receipt of one page, whose print loads an image too: no file of it comes before the test has what it asks for. */
const RECEIPT =
  '<p>receipt<style>@media print { p { background-image: url(http://print.localhost/image?held) } }</style>';

/**
 * A page that prints itself with nine pages, tells the server so, and is held
 * up for 3 s as it does; `?leave` sends its tab on first, to a page that comes
 * once the print began.
 */
const HELD = JSON.stringify(
  page(
    9,
    4,
    `const leaves = location.search.includes('leave');
     addEventListener('beforeprint', () => { if (own) navigator.sendBeacon('/began'); });
     for (let i = 0; i < 6; i += 1) addEventListener('beforeprint', () => { if (own) stall(500); });
     setTimeout(() => { if (leaves) location.href = '/asked?began'; call(); }, 1500);`,
  ),
).replaceAll('</', '<\\/');

const PAGES: Readonly<Record<string, string>> = {
  '/asked': page(4, 4),
  // Longer than what `/late` prints of itself.
  '/more': page(5, 5),
  // Five long prints of its own, which land some seconds after it went.
  '/long': page(70, 4, 'setTimeout(() => { for (let i = 0; i < 5; i += 1) call(); }, 120);'),
  // Cross-origin isolated (`?isolated`), so that the next page is in another
  // process and does not wait for this one, which takes its time before its
  // own print begins: that ends while the next page is printed.
  '/late': page(
    1,
    4,
    "addEventListener('beforeprint', () => { if (own) stall(1200); }); setTimeout(() => call(), 120);",
  ),
  // Its print for another never begins: there is nothing left to print.
  // `?long` is at it for as long as a print of `/held` takes to come.
  '/gone': page(
    1,
    4,
    "asPrinted(() => { stall(location.search.includes('long') ? 4000 : 400); document.documentElement.remove(); });",
  ),
  // Its print loads an image the page does not: "/image?500" answers after
  // 500 ms, "/image?never" never ends (F345).
  ...Object.fromEntries(
    ['0', '500', '3000', 'never'].map((after) => [
      `/image-${after}`,
      page(4, 4, '', printImage(after)),
    ]),
  ),
  // The same with a frame, which hears of the page's print too.
  '/image-framed': page(4, 4, '', `${printImage('500')}${FRAME}`),
  // As it is printed, and its print waits for an image: a frame writes itself
  // anew and prints a receipt; `?gone` takes it
  // away then, `?on` sends it on before its file is there.
  '/receipt-meanwhile': page(
    9,
    4,
    `const frame = document.createElement('iframe'); document.body.prepend(frame);
     asPrinted(() => setTimeout(() => {
       const inner = frame.contentDocument; inner.open(); inner.write('<p>receipt'); inner.close();
       setTimeout(() => { frame.contentWindow.print(); if (location.search === '?gone') setTimeout(() => frame.remove(), 100); if (location.search === '?on') frame.src = '/inner'; }, 100);
     }, 1000));`,
    `${printImage('3000')}<iframe sandbox src="/inner"></iframe>`,
  ),
  // The same at once. The receipt's own file does not come before the test ends.
  '/receipt-at-once': page(
    9,
    4,
    `const frame = document.createElement('iframe'); document.body.prepend(frame);
     asPrinted(() => setTimeout(() => {
       const inner = frame.contentDocument; inner.open(); inner.write(${JSON.stringify(RECEIPT)}); inner.close();
       frame.contentWindow.print();
     }, 0));`,
    printImage('3000'),
  ),
  // The same as the page loads, before the keys: it says so once the
  // receipt's image was asked for; `?gone` takes the frame away then.
  '/receipt-before': page(
    9,
    4,
    `const frame = document.createElement('iframe'); document.body.prepend(frame);
     const inner = frame.contentDocument; inner.open(); inner.write(${JSON.stringify(RECEIPT)}); inner.close();
     setTimeout(async () => { frame.contentWindow.print(); await fetch('/printing'); if (location.search === '?gone') frame.remove(); document.body.dataset.printed = ''; }, 100);`,
    printImage('9000'),
  ),
  // As advertisements do while the page is printed: one frame goes, one comes,
  // one moves on, one moves within its page, and one may run no script.
  '/image-busy': page(
    4,
    4,
    `const [gone, moves, within] = document.querySelectorAll('iframe');
     asPrinted(() => setTimeout(() => {
       gone.remove(); moves.src = '/inner?next'; within.contentWindow.location.hash = 'a';
       const come = document.createElement('iframe'); come.src = '/inner?come'; come.style = 'position:absolute;top:0'; document.body.append(come);
       void come.contentDocument.title;
     }, 500));
     const early = document.createElement('iframe'); early.src = '/inner?early'; early.style = 'position:absolute;top:0'; document.body.append(early);
     early.contentDocument.title = 'touched before its page came';`,
    `${printImage('3000')}${FRAME.repeat(3)}<iframe sandbox src="/inner"></iframe><iframe src="http://frame.localhost/inner"></iframe>`,
  ),
  // The same with a tab the click opened, whose site has not answered, so
  // that the driver never reports it: it is printed and closed.
  '/tab-at-once': page(
    9,
    4,
    `let other; onclick = () => { other = open('/withheld'); };
     asPrinted(() => {
       other.document.write(${JSON.stringify(RECEIPT)}); other.document.close(); other.print(); other.close();
       navigator.sendBeacon('/receipt-printed');
     });`,
    printImage('3000'),
  ),
  // Prints itself with nine pages and an image that takes 3 s.
  '/prints-slowly': page(9, 4, 'setTimeout(() => call(), 300);', printImage('3000')),
  // Prints itself with nine pages some time after it was printed for another, when that file was read.
  '/after': page(
    9,
    4,
    "addEventListener('afterprint', () => { if (!own) setTimeout(() => { call(); document.body.dataset.printed = ''; }, 1500); });",
  ),
  // Prints itself just after the keys.
  '/echo': page(
    2,
    4,
    'let once = false; asPrinted(() => { if (!once) { once = true; setTimeout(() => call(), 1); } });',
  ),
  '/inner': page(1, 1),
  '/frame': page(2, 4, "asPrinted(() => { frames[0].eval('call()'); });", FRAME),
  '/frame-instead': page(
    2,
    4,
    "asPrinted(() => { frames[0].eval('call()'); document.documentElement.remove(); });",
    FRAME,
  ),
  // A cross-origin isolated page, whose frame of another site is in another
  // process and prints itself while the page is held up in its own print.
  '/isolated': page(
    2,
    4,
    "asPrinted(() => { frames[0].postMessage('print', '*'); stall(800); document.documentElement.remove(); });",
    '<iframe src="http://frame.localhost/told?isolated"></iframe>',
  ),
  '/told': page(1, 1, 'onmessage = () => call();'),
  // A tab it opened prints in place of it.
  '/popup-instead': page(
    2,
    4,
    "let other; onclick = () => { other ??= open('/inner'); setTimeout(() => { document.body.dataset.opened = ''; }, 1000); }; asPrinted(() => { other.eval('call()'); document.documentElement.remove(); });",
  ),
  // Opens a window or a tab so many milliseconds after `Control` went down,
  // once, and says when that has asked for its page, or that none came: a page
  // that was just printed is given none.
  '/window-at-keys': page(
    2,
    4,
    `const { searchParams } = new URL(location);
     addEventListener('keydown', ({ key }) => {
       if (key !== 'Control') return;
       setTimeout(() => {
         const opened = open('/inner', '_blank', searchParams.get('as') === 'window' ? 'width=500,height=400' : '');
         const look = setInterval(() => {
           if (opened !== null && !opened.closed && opened.location.pathname !== '/inner') return;
           clearInterval(look);
           document.body.dataset.opened = '';
         }, 50);
       }, Number(searchParams.get('after')));
     }, { once: true });`,
  ),
  // As pages print a receipt: a frame written and printed, unasked.
  '/receipt': page(
    2,
    4,
    `const frame = document.createElement('iframe'); document.body.prepend(frame);
     setTimeout(() => frame.contentWindow.print(), 100);`,
  ),
  // Writes itself anew, which drops every listener of the document.
  '/rewritten': `<!doctype html><script>addEventListener('load', () => setTimeout(() => {
    document.open(); document.write(${JSON.stringify('<!doctype html><style>.p{break-after:page}</style>' + '<p class=p>again</p>'.repeat(4))}); document.close();
  }, 50));</script>`,
  // The same with an image of its print's own.
  '/rewritten-image': `<!doctype html><script>addEventListener('load', () => setTimeout(() => {
    document.open(); document.write(${JSON.stringify(`<!doctype html>${printImage('500')}<h1>print again</h1>`)}); document.close();
  }, 50));</script>`,
  '/frames': page(4, 4, '', `${FRAME}<iframe src="http://frame.localhost/inner"></iframe>`),
  // Writes itself anew, and prints itself
  // long after its tab closed: that ends the handler that runs and no other.
  '/held': `<!doctype html><script>addEventListener('load', () => setTimeout(() => {
    document.open(); document.write(${HELD}); document.close();
  }, 50));</script>`,
  // The same, sooner.
  '/held-now': `<!doctype html><script>addEventListener('load', () => setTimeout(() => {
    document.open(); document.write(${HELD.replace('1500', '0')}); document.close();
  }, 0));</script>`,
  // The same as `/held`, whose process a service worker holds too.
  '/held-by-worker': `<!doctype html><script>navigator.serviceWorker.register('/worker.js').then(() => navigator.serviceWorker.ready).then(() => {
    document.open(); document.write(${HELD}); document.close();
  });</script>`,
  '/worker.js':
    "addEventListener('install', () => skipWaiting()); addEventListener('fetch', () => undefined);",
  '/shop': page(4, 4),
  // A consent dialog whose answer also opens a tab: the page `?to` names.
  '/asks': page(
    4,
    4,
    "document.querySelector('button').onclick = () => { document.getElementById('ask').remove(); open(new URL(location).searchParams.get('to'), '_blank'); };",
    '<div id=ask class=cookie-box><button>Reject all</button> <button>Accept all</button></div>',
  ),
  // Opens a tab whose address the server answers when the test says so:
  // until then the driver does not report that tab.
  '/opens': page(
    2,
    4,
    "onclick = () => { open('/withheld', '_blank', new URL(location).searchParams.get('as')); setTimeout(() => { document.body.dataset.opened = ''; }, 300); };",
  ),
  // A crawl's page: the click on its link opens such a tab beside, or the page `?to` names.
  '/list': page(
    2,
    2,
    "document.querySelector('a').onclick = () => { const asked = new URL(location).searchParams; open(asked.get('to') ?? '/withheld', '_blank', asked.get('as')); };",
    '<p><a href="/shop">the shop</a></p>',
  ),
  // Keeps the keys from the browser and prints itself as it is given them.
  '/on-key': page(
    9,
    4,
    "onclick = () => { document.body.dataset.opened = ''; }; addEventListener('keydown', (event) => { if (event.key !== 'p') return; event.preventDefault(); const how = location.search; if (how === '?then') Promise.resolve().then(() => call()); else if (how === '?later') setTimeout(() => call(), 0); else call(); });",
  ),
  // Keeps a Mac's print keys from the browser, and no others.
  '/keeps-command': page(
    2,
    4,
    "addEventListener('keydown', (event) => { if (event.metaKey && event.key === 'p') event.preventDefault(); });",
  ),
  // What each key finds: the next number of every kind the window counts out.
  '/counts': `<!doctype html><body>counts<script>
    const found = [];
    const note = (event) => {
      const row = [event.type, event.key ?? ''];
      for (const ask of [setTimeout, requestAnimationFrame, requestIdleCallback]) row.push(ask(() => {}));
      found.push(row);
      setTimeout(() => { document.body.dataset.found = JSON.stringify(found); }, 50);
    };
    for (const type of ['keydown', 'keyup']) addEventListener(type, note);
  </script>`,
  // Says what its window holds, in every kind of tab and frame.
  '/worlds': `<!doctype html><body><script>
    const tell = (where, ms = 300) => setTimeout(() => {
      const names = Object.getOwnPropertyNames(window).filter((name) => /kage|print/i.test(name));
      new Image().src = 'http://print.localhost/told-of?' + new URLSearchParams({ where, names });
    }, ms);
    onclick = () => {
      if (window.frames.length === 0) return;
      if (document.body.dataset.opened === undefined) open('/worlds?as=popup');
      else open('/worlds?as=noopener', '_blank', 'noopener');
      setTimeout(() => { document.body.dataset.opened = ''; }, 1500);
    };
    const as = new URL(location).searchParams.get('as') ?? 'top';
    tell(as);
    addEventListener('beforeprint', () => tell('printed-' + as, 0));
    if (as === 'top') document.body.innerHTML = '<h1>x</h1><iframe src="/worlds?as=frame"></iframe><iframe src="http://frame.localhost/worlds?as=foreign"></iframe><iframe src="/worlds?as=rewritten"></iframe>';
    if (as === 'rewritten') onload = () => setTimeout(() => {
      document.open();
      document.write('<body><script>(' + tell + ')("anew")</' + 'script>');
      document.close();
    }, 500);
  </script>`,
};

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

/** How many pages a PDF has. */
const pagesOf = (data: Buffer): number =>
  objectsOf(data).match(/\/Type\s*\/Page[^s]/g)?.length ?? 0;

/** The sizes its pages have, in whole points. */
const sizesOf = (data: Buffer): string[] => [
  ...new Set(
    [...objectsOf(data).matchAll(/\/MediaBox\s*\[\s*0 0 ([\d.]+) ([\d.]+)/g)].map(
      ([, width, height]) => `${Number(width).toFixed()}x${Number(height).toFixed()}`,
    ),
  ),
];

const capture = (pdf: boolean): CaptureOptions => ({
  dom: false,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: pdf ? {} : null,
});

// Room for a slow shared runner.
describe('whose print a PDF is (F262)', { timeout: 180_000 }, () => {
  let server: Server;
  let proxy: Awaited<ReturnType<typeof startTestProxy>>;
  let root = '';
  let engine: Engine;
  let persona: FingerprintDocument;
  let count = 0;
  /** The `Cookie` header of the last request for a path. */
  const sent = new Map<string, string | undefined>();
  /** A page said that its own print begins. */
  const told = new EventEmitter();
  /** Whether one did since `/held` was asked for last. */
  let printBegan = false;
  /** The requests for `/withheld` that wait for their answer. */
  let withheld: ServerResponse[] = [];
  /** Whether each is answered as it comes, while the engine closes its tab. */
  let answering = false;
  /** What was asked for, and when a request was given up before its answer. */
  let asked: string[] = [];
  /** The images that wait for the test to end. */
  const images: ServerResponse[] = [];
  /** What waits for a print to ask for such an image. */
  const printing: ServerResponse[] = [];
  const answerImage = (response: ServerResponse) => {
    response.writeHead(200, { 'content-type': 'image/svg+xml', 'cache-control': 'no-store' });
    response.end('<svg xmlns="http://www.w3.org/2000/svg" width="3" height="3"/>');
  };
  /** Answers what waits: a test starts with nothing of the one before. */
  const letGo = () => {
    images.splice(0).forEach(answerImage);
    for (const response of printing.splice(0)) {
      response.end();
    }
  };
  /** Answers them with a page in a process of its own, which prints itself as soon as it can. */
  const answer = () => {
    for (const response of withheld.splice(0)) {
      response.writeHead(200, {
        'content-type': 'text/html',
        'cross-origin-opener-policy': 'same-origin',
        'cross-origin-embedder-policy': 'require-corp',
      });
      response.end(PAGES['/held']?.replace('1500', '30'));
    }
  };

  beforeAll(async () => {
    server = createServer((request, response) => {
      const url = new URL(request.url ?? '/', `http://${request.headers.host ?? 'localhost'}`);
      const body = PAGES[url.pathname];
      sent.set(url.pathname, request.headers.cookie);
      asked.push(url.pathname + (url.pathname === '/told-of' ? url.search : ''));
      if (url.pathname === '/held') {
        printBegan = false;
      }
      if (url.pathname === '/began') {
        printBegan = true;
        told.emit('began');
      }
      if (url.pathname === '/withheld') {
        withheld.push(response);
        if (answering) {
          answer();
        }
        response.on('close', () => {
          asked.push(response.writableFinished ? 'answered' : 'given up');
        });
        return;
      }
      if (url.pathname === '/printing' || url.search === '?held') {
        (url.pathname === '/printing' ? printing : images).push(response);
        if (images.length > 0) {
          for (const waits of printing.splice(0)) {
            waits.end();
          }
        }
        return;
      }
      if (url.pathname === '/image') {
        if (url.search === '?never') {
          // A byte a second and no end: Firefox gives a silent connection up
          // 5 s after the machine's network changed, as when a container ends.
          response.writeHead(200, { 'content-type': 'image/svg+xml' });
          const more = setInterval(() => response.write(' '), 1_000);
          response.on('close', () => {
            clearInterval(more);
          });
        } else {
          setTimeout(answerImage, Number(url.search.slice(1)), response);
        }
        return;
      }
      response.writeHead(body === undefined ? 404 : 200, {
        'content-type': url.pathname.endsWith('.js') ? 'text/javascript' : 'text/html',
        ...(url.searchParams.has('cookie') ? { 'set-cookie': 'own=1; Path=/' } : {}),
        ...(url.searchParams.has('isolated')
          ? {
              'cross-origin-opener-policy': 'same-origin',
              'cross-origin-embedder-policy': 'require-corp',
              'cross-origin-resource-policy': 'cross-origin',
            }
          : {}),
      });
      if (url.searchParams.has('began') && !printBegan) {
        // The page that asks for it would else be gone before its print begins, now and then.
        told.once('began', () => response.end(body));
        return;
      }
      // Slow: the page before it is there for a while yet.
      setTimeout(() => response.end(body ?? ''), url.searchParams.has('slow') ? 600 : 0);
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    proxy = await startTestProxy({ httpPort: (server.address() as AddressInfo).port });
    root = await mkdtemp(path.join(tmpdir(), 'kage-print-firefox-'));
    engine = await createEngine({
      personasDir: path.join(root, 'personas'),
      gl: 'llvmpipe',
      selftestPages: [],
      log: silentLog,
    });
    persona = (
      await engine.generatePersona({
        seed: 'ab'.repeat(32),
        claimed_os: 'windows',
        languages: ['de-DE', 'de', 'en'],
        generator: 'camoufox-js',
        screen: { max_width: 1920, max_height: 1080 },
      })
    ).fingerprint as FingerprintDocument;
  }, 120_000);

  afterAll(async () => {
    try {
      await engine.close();
      await proxy.stop();
      server.close();
    } finally {
      await removeTempFolder(root);
    }
  }, 120_000);

  const env = () => ({
    artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
    defaultArtifactPrefix: 'print',
  });
  const pages = async (pdf: { path: string } | null) =>
    pdf === null ? null : pagesOf(await readFile(path.join(root, 'artifacts', pdf.path)));

  /** How many pages the PDFs of a flow's `pdf` steps have, each `null` or why where there is none. */
  const printedIn = (events: readonly FlowEvent[]) =>
    Promise.all(
      events.flatMap((event) =>
        event.type === 'step' && event.action === 'pdf'
          ? [event.ok ? pages(event.capture?.pdf ?? null) : Promise.resolve(event.error)]
          : [],
      ),
    );
  const partsOf = (context: EngineContext) =>
    (context as unknown as { parts: FirefoxContextParts }).parts;

  /** Runs `act` in a context of its own. */
  const withContext = async (
    act: (context: EngineContext) => Promise<void>,
    document = persona,
  ) => {
    count += 1;
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint: document,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'de-DE',
      languages: ['de-DE', 'de', 'en'],
      timezone: 'Europe/Berlin',
      geolocation: { latitude: 52.52, longitude: 13.405, accuracy_m: 35 },
      screen: document.native.screen,
      profile_dir: `personas/p${String(count)}`,
    });
    try {
      await act(context);
    } finally {
      letGo();
      await context.close();
      // What was asked for meanwhile.
      letGo();
    }
  };

  /**
   * Waits until so many prints have asked for their image. A print may say
   * that it began, and be refused, before its image is asked for.
   */
  const imagesAsked = (count: number) =>
    vi.waitFor(
      () => {
        expect(asked.filter((what) => what === '/image')).toHaveLength(count);
      },
      { timeout: 20_000 },
    );

  /** Waits until the open page's own or its frame's print asked for its image, and the page answers again. */
  const printsOn = async (context: EngineContext) => {
    await imagesAsked(1);
    await (context as FirefoxContext).page.evaluate('0');
  };

  /** Loads a page; resolves with how many pages its PDF has, `null` without one, or why there is none. */
  const load = async (
    context: EngineContext,
    address: string,
    {
      pdf = false,
      tab,
      restMs = 0,
      linkOf,
      selector,
      answers = false,
    }: {
      pdf?: boolean;
      tab?: string;
      restMs?: number;
      linkOf?: string;
      /** What the page has once it is ready for the capture. */
      selector?: string;
      /** Whether the persona answers the page's consent dialog; it has one then. */
      answers?: boolean;
    } = {},
  ): Promise<number | string | null> => {
    try {
      const result = await context.navigate(
        {
          url: address.startsWith('http') ? address : `http://print.localhost/${address}`,
          wait: {
            until: 'load',
            extra_ms: restMs,
            ...(selector === undefined ? {} : { selector }),
          },
          capture: capture(pdf),
          ...(tab === undefined ? {} : { tab }),
          ...(linkOf !== undefined
            ? {
                behavior: {
                  seed: 'cd'.repeat(32),
                  entry: { from_url: `http://print.localhost/${linkOf}`, max_backs: 0 },
                },
              }
            : {}),
          ...(answers
            ? {
                behavior: {
                  seed: 'cd'.repeat(32),
                  consent: {
                    answer: 'reject' as const,
                    sites: [],
                    platforms: [],
                    text: {
                      container: ['cookie'],
                      reject: ['reject all'],
                      accept: ['accept all'],
                      settings: [],
                      panel_reject: [],
                      save: [],
                    },
                  },
                },
              }
            : {}),
        },
        env(),
      );
      if (answers) {
        expect(result.behavior?.consent).toMatchObject({ outcome: 'answered' });
      }
      if (result.error?.code === 'aborted') {
        // Firefox loads nothing into a tab whose page is about to print.
        return await load(context, address, {
          pdf,
          restMs,
          ...(tab === undefined ? {} : { tab }),
          ...(selector === undefined ? {} : { selector }),
        });
      }
      expect(result.error).toBeNull();
      return await pages(result.pdf);
    } catch (error) {
      if (error instanceof PrintUnavailable) {
        return error.message;
      }
      throw error;
    }
  };

  it.each([
    ['windows', '612x792', true],
    ['macos', '612x792', true],
    // The persona's locale is German. A4 is 595.28 points wide, and Firefox gives a page whole
    // points, rounded up.
    ['linux', '596x842', false],
  ] as const)('has the paper of a new Firefox on %s (F340)', async (os, size, noted) => {
    const { fingerprint } = await engine.generatePersona({
      seed: 'ab'.repeat(32),
      claimed_os: os,
      languages: ['de-DE', 'de', 'en'],
      generator: 'camoufox-js',
    });
    await withContext(async (context) => {
      const result = await context.navigate(
        {
          url: 'http://print.localhost/asked',
          wait: { until: 'load', extra_ms: 0 },
          capture: capture(true),
        },
        env(),
      );
      const file = await readFile(path.join(root, 'artifacts', result.pdf?.path ?? ''));
      expect(sizesOf(file)).toEqual([size]);
      // The PDF asked for is an A4 one.
      expect(result.capture_notes.map((note) => note.kind)).toEqual(
        noted ? ['options_ignored'] : [],
      );
      // The keys are those of its system (F564).
      const { page: tab } = context as unknown as { page: Page };
      expect(
        await tab.evaluate<boolean[]>(
          '[window.kagePrint.key?.metaKey, window.kagePrint.key?.ctrlKey]',
        ),
      ).toEqual([os === 'macos', os !== 'macos']);
    }, fingerprint as FingerprintDocument);
  });

  it('is none, where the page of a persona with a Mac keeps Command and p from the browser (F564)', async () => {
    const { fingerprint } = await engine.generatePersona({
      seed: 'ab'.repeat(32),
      claimed_os: 'macos',
      languages: ['de-DE', 'de', 'en'],
      generator: 'camoufox-js',
    });
    await withContext(async (context) => {
      const events: FlowEvent[] = [];
      await context.flow(
        {
          actions: [
            { action: 'goto', url: 'http://print.localhost/keeps-command' },
            { action: 'click', selector: 'h1' },
          ],
          capture: capture(true),
        },
        env(),
        (event) => events.push(event),
      );
      const last = events.at(-1);
      expect(last).toMatchObject({ type: 'final', result: { pdf: null } });
      expect(JSON.stringify(last)).toContain(
        'the page kept the keys that print it from the browser',
      );
    }, fingerprint as FingerprintDocument);
  });

  it('is the page asked for, where another request’s page printed itself at length', async () => {
    await withContext(async (context) => {
      await load(context, 'long');
      // Its prints land some seconds on, while the next request's page is printed.
      expect(await load(context, 'asked', { pdf: true, restMs: 5_000 })).toBe(4);
    });
  });

  it('is the page asked for, where the page before in the same tab prints itself only once it went, out of another process', async () => {
    await withContext(async (context) => {
      expect(await load(context, 'asked', { pdf: true, tab: 'job' })).toBe(4);
      await load(context, 'late?isolated', { tab: 'job' });
      expect(await load(context, 'more?slow', { pdf: true, tab: 'job' })).toBe(5);
      expect(context.worn).toBeNull();
    });
  });

  it('is none, where the page takes its own print back while that of the page before lands', async () => {
    await withContext(async (context) => {
      expect(await load(context, 'asked', { pdf: true, tab: 'job' })).toBe(4);
      await load(context, 'late?isolated', { tab: 'job' });
      expect(await load(context, 'gone?slow', { pdf: true, tab: 'job' })).toBeNull();
      // Its next request gets another browser.
      expect(context.worn).toBe(AWAITED);
    });
  });

  it('has a file of its own, and the page’s own prints have another (F445)', async () => {
    await withContext(async (context) => {
      const { printDir } = partsOf(context);
      const events: FlowEvent[] = [];
      await context.flow(
        {
          actions: [
            { action: 'goto', url: 'http://print.localhost/after' },
            { action: 'pdf', options: {} },
            { action: 'wait_for', selector: 'body[data-printed]' },
            { action: 'wait_for', ms: 1_500 },
          ],
          capture: capture(false),
        },
        env(),
        (event) => events.push(event),
      );
      expect(await printedIn(events)).toEqual([4]);
      // Its own print of nine pages is where the browser was told to put one.
      await ownLanded(context);
      expect((await readdir(printDir)).filter((name) => KEYS_FILE.test(name))).toEqual([]);
      expect(context.worn).toBeNull();
    });
  });

  it.each([
    ['image-0', 4],
    ['image-500', 4],
    ['image-3000', 4],
    ['image-framed', 4],
    ['image-busy', 4],
    // Frames that write themselves anew and print a receipt meanwhile.
    ['receipt-meanwhile', 4],
    ['receipt-meanwhile?gone', 4],
    ['receipt-meanwhile?on', 4],
    ['receipt-at-once', 4],
    // The page itself wrote itself anew.
    ['rewritten-image', 1, 'h1'],
  ])(
    'is the page’s, where its print loads an image of its own: %s (F345, F445)',
    async (address, own, selector?: string) => {
      await withContext(async (context) => {
        expect(
          await load(context, address, {
            pdf: true,
            ...(selector === undefined ? {} : { selector }),
          }),
        ).toBe(own);
        expect(context.worn).toBeNull();
      });
    },
  );

  // The fault of 2.2.0 (F445): the receipt's file came as the page's own was waited for.
  it.each(['', '?gone'])(
    'is never that of a frame whose print began before the keys and lands before the page’s (receipt-before%s, F445)',
    async (how) => {
      await withContext(async (context) => {
        asked = [];
        // Both prints asked for their image: the receipt's comes now, the page's seconds later.
        const [printed] = await Promise.all([
          load(context, `receipt-before${how}`, { pdf: true, selector: 'body[data-printed]' }),
          imagesAsked(2).then(letGo),
        ]);
        expect(printed).toBe(4);
        expect(context.worn).toBeNull();
      });
    },
  );

  it('is never that of such a frame of the page before in the same tab (F345, F445)', async () => {
    await withContext(async (context) => {
      await load(context, 'asked', { pdf: true, tab: 'job' });
      asked = [];
      await load(context, 'receipt-before', { tab: 'job' });
      await printsOn(context);
      const [printed] = await Promise.all([
        load(context, 'image-3000', { pdf: true, tab: 'job' }),
        imagesAsked(2).then(letGo),
      ]);
      expect(printed).toBe(4);
      expect(context.worn).toBeNull();
    });
  });

  it('is never that of such a frame of the page a flow left (F345, F445)', async () => {
    await withContext(async (context) => {
      asked = [];
      const events: FlowEvent[] = [];
      await Promise.all([
        context.flow(
          {
            actions: [
              { action: 'goto', url: 'http://print.localhost/receipt-before' },
              { action: 'wait_for', selector: 'body[data-printed]' },
              { action: 'goto', url: 'http://print.localhost/image-3000' },
              { action: 'pdf', options: {} },
            ],
            capture: capture(false),
          },
          env(),
          (event) => events.push(event),
        ),
        imagesAsked(2).then(letGo),
      ]);
      expect(await printedIn(events)).toEqual([4]);
    });
  });

  it('is none, with the reason, where the image of the print never comes, and the page is kept (F345)', async () => {
    await withContext(async (context) => {
      const result = await context.navigate(
        {
          url: 'http://print.localhost/image-never',
          wait: { until: 'load' },
          capture: { ...capture(true), dom: true },
        },
        env(),
      );
      expect(result).toMatchObject({
        error: null,
        status: 200,
        pdf: null,
        side_effects: ['beforeprint', 'afterprint'],
        capture_notes: [{ capture: 'pdf', kind: 'not_taken' }],
      });
      expect(result.capture_notes[0]?.message).toContain('made no file');
      expect(result.dom_html).toContain('print');
      // Its file could still come in place of the next one's.
      expect(context.worn).toBe(AWAITED);
    });
  });

  it.each([
    ['image-500', 4, 2],
    // Its own print dies: the only file that comes is the other's.
    ['gone', null, 1],
  ])(
    'is never that of the page before, whose print still waits for its image: %s (F345)',
    async (address, own, prints) => {
      await withContext(async (context) => {
        await load(context, 'asked', { pdf: true, tab: 'job' });
        asked = [];
        await load(context, 'prints-slowly', { tab: 'job' });
        await printsOn(context);
        expect(await load(context, address, { pdf: true, tab: 'job' })).toBe(own);
        await imagesAsked(prints);
      });
    },
  );

  it('is the page’s, where the page prints itself just after the keys', async () => {
    await withContext(async (context) => {
      expect(await load(context, 'echo', { pdf: true })).toBe(4);
    });
  });

  it.each([
    ['frame', 4],
    // Only the frame's file is there.
    ['frame-instead', null],
    ['isolated?isolated', null],
  ])('is never a frame’s that prints as the page does (%s)', async (address, own) => {
    await withContext(async (context) => {
      expect(await load(context, address, { pdf: true })).toBe(own);
    });
  });

  it('is the page’s, where it has frames, of other sites too', async () => {
    await withContext(async (context) => {
      for (const address of ['frames', 'frames?again']) {
        expect(await load(context, address, { pdf: true, tab: 'job' })).toBe(4);
      }
      expect(context.worn).toBeNull();
    });
  });

  it('is the page’s, where a frame printed a receipt before', async () => {
    await withContext(async (context) => {
      expect(await load(context, 'receipt', { pdf: true, restMs: 1_000 })).toBe(4);
    });
  });

  it('is the page’s, where the page wrote itself anew', async () => {
    await withContext(async (context) => {
      expect(await load(context, 'rewritten', { pdf: true, restMs: 1_000 })).toBe(4);
    });
  });

  it.each([
    ['window', 0],
    ['window', 15],
    ['window', 30],
    ['window', 45],
    ['tab', 0],
    ['tab', 15],
    ['tab', 30],
    ['tab', 45],
  ])('is the page’s where a %s comes %d ms after its keys begin (F572)', async (as, after) => {
    await withContext(async (context) => {
      asked = [];
      // The browser prints some 65 ms after the keys began. On a busy machine
      // the page's timer may be later than that, and the round shows nothing.
      for (let round = 1; round <= 5 && !asked.includes('/inner'); round += 1) {
        const events: FlowEvent[] = [];
        await context.flow(
          {
            actions: [
              {
                action: 'goto',
                url: `http://print.localhost/window-at-keys?as=${as}&after=${String(after)}`,
              },
              // Without a click the browser opens nothing.
              { action: 'click', selector: 'h1' },
              { action: 'pdf', options: {} },
              // The flow's end closes a window that has asked for nothing yet.
              { action: 'wait_for', selector: 'body[data-opened]', timeout_ms: 10_000 },
            ],
            capture: capture(false),
          },
          env(),
          (event) => events.push(event),
        );
        expect(await printedIn(events)).toEqual([4]);
      }
      expect(asked).toContain('/inner');
    });
  });

  it('is never that of a tab the flow’s page opened', async () => {
    await withContext(async (context) => {
      const events: FlowEvent[] = [];
      await context.flow(
        {
          actions: [
            { action: 'goto', url: 'http://print.localhost/popup-instead' },
            { action: 'click', selector: 'h1' },
            { action: 'wait_for', selector: 'body[data-opened]' },
          ],
          capture: capture(true),
        },
        env(),
        (event) => events.push(event),
      );
      const result = events.at(-1);
      // The page is kept; only its PDF is left out: the file that came is the other tab's.
      expect(result).toMatchObject({ result: { error: null, pdf: null } });
      expect(context.worn).toBe(AWAITED);
    });
  });

  /**
   * Waits until the page's own print of nine pages is where the browser was told to put one.
   *
   * @param cut whether it may break off after its first page, as it does where the page's process ends with its tab.
   */
  const ownLanded = (context: EngineContext, cut = false) =>
    vi.waitFor(
      async () => {
        const file = path.join(partsOf(context).printDir, PRINTED_FILE);
        expect(cut ? [1, 9] : [9]).toContain(pagesOf(await readFile(file)));
      },
      { timeout: 20_000 },
    );

  /** Loads a page that prints itself, and resolves once that print is held up. */
  const hold = async (context: EngineContext, address: string, tab?: string): Promise<void> => {
    const began = once(told, 'began');
    await load(context, address, tab === undefined ? {} : { tab });
    await began;
  };

  it.each([
    ['held', true],
    ['held?isolated', true],
    ['held?isolated&leave', true],
    // The worker keeps the process, and the print whole.
    ['held-by-worker', false],
  ] as const)(
    'is none of a page of the request before that prints itself after its tab closed (%s)',
    async (address, cut) => {
      await withContext(async (context) => {
        expect(await load(context, 'asked', { pdf: true })).toBe(4);
        await hold(context, address);
        expect(await load(context, 'gone?long', { pdf: true })).toBeNull();
        // Else nothing is checked here.
        await ownLanded(context, cut);
      });
    },
  );

  it('costs the requests after a page that is stuck in a script nothing but that page’s tab', async () => {
    await withContext(async (context) => {
      for (const pdf of [false, true]) {
        expect(await load(context, 'asked', { pdf: true })).toBe(4);
        // Stuck for good.
        await (context as FirefoxContext).page.evaluate('setTimeout(() => { for (;;); }, 50)');
        await sleep(500);
        const began = performance.now();
        expect(await load(context, 'more', { pdf })).toBe(pdf ? 5 : null);
        // A stuck page is waited for nowhere; a read of one would take 20 s.
        expect(performance.now() - began).toBeLessThan(15_000);
      }
      expect(context.worn).toBeNull();
    });
  });

  it('is none of a page of the same tab that prints itself after it went', async () => {
    await withContext(async (context) => {
      expect(await load(context, 'asked', { pdf: true, tab: 'job' })).toBe(4);
      await hold(context, 'held?isolated', 'job');
      expect(await load(context, 'gone?long', { pdf: true, tab: 'job' })).toBeNull();
      await ownLanded(context);
    });
  });

  it('is the page’s in the same browser, whatever held the process of the one before, and leaves another browser alone', async () => {
    await withContext(async (context) => {
      await withContext(async (other) => {
        await load(other, 'held-by-worker');
        await load(context, 'shop?cookie');
        for (const address of ['held', 'held-by-worker']) {
          await hold(context, address);
          expect(await load(context, 'shop', { pdf: true })).toBe(4);
          // What the persona's session holds is still there.
          expect(sent.get('/shop')).toBe('own=1');
          expect(context.worn).toBeNull();
        }
        expect(await load(other, 'asked', { pdf: true })).toBe(4);
        expect(other.worn).toBeNull();
      });
    });
  });

  it.each(['inner', 'inner?isolated', 'withheld'])(
    'is the page’s, where the answer to its consent dialog opened a tab (%s)',
    async (to) => {
      await withContext(async (context) => {
        withheld = [];
        expect(await load(context, `asks?to=/${to}`, { pdf: true, answers: true })).toBe(4);
        expect(context.worn).toBeNull();
      });
    },
  );

  /** Runs a flow that loads a page and clicks on it; how many pages the PDF of its final page has. */
  const click = async (
    context: EngineContext,
    address: string,
    pdf: boolean,
    times = 1,
  ): Promise<number | null | undefined> => {
    const events: FlowEvent[] = [];
    await context.flow(
      {
        actions: [
          { action: 'goto', url: `http://print.localhost/${address}` },
          ...Array.from({ length: times }, () => [
            { action: 'click' as const, selector: 'h1' },
            { action: 'wait_for' as const, selector: 'body[data-opened]' },
          ]).flat(),
          // What the last click opened says so meanwhile.
          { action: 'wait_for', ms: times * 600 },
        ],
        capture: capture(pdf),
      },
      env(),
      (event) => events.push(event),
    );
    const last = events.at(-1);
    return last?.type === 'final' ? pages(last.result.pdf) : undefined;
  };
  /**
   * Has the session leave the tabs a page opened open, as an engine without
   * a word for those the driver has not reported did before F280: a PDF is
   * not to depend on it.
   */
  const keepingTabs = (context: EngineContext) => {
    Object.assign(context, { closeOtherTabs: () => Promise.resolve() });
  };

  it('is never that of a tab that printed itself and went while the page’s print waits for its image (F345)', async () => {
    await withContext(async (context) => {
      keepingTabs(context);
      withheld = [];
      asked = [];
      const events: FlowEvent[] = [];
      await context.flow(
        {
          actions: [
            { action: 'goto', url: 'http://print.localhost/tab-at-once' },
            { action: 'click', selector: 'h1' },
            { action: 'pdf', options: {} },
          ],
          capture: capture(false),
        },
        env(),
        (event) => events.push(event),
      );
      await vi.waitFor(
        () => {
          expect(asked).toContain('/receipt-printed');
        },
        { timeout: 20_000 },
      );
      expect(await printedIn(events)).toEqual([4]);
      expect(context.worn).toBeNull();
    });
  });

  it.each(['', 'noopener', 'noopener,width=300,height=300'])(
    'is the page’s, where a tab of the request before is still there, which its driver has not reported (opened as "%s")',
    async (as) => {
      await withContext(async (context) => {
        keepingTabs(context);
        const { context: browser, otherTabs } = partsOf(context);
        for (const [turn, after] of [0, 150, null].entries()) {
          withheld = [];
          await click(context, `opens?as=${encodeURIComponent(as)}`, false);
          expect(withheld).toHaveLength(1);
          if (turn === 0) {
            // Were another driver to report it, or not to list it, this would tell.
            expect(browser.pages()).toHaveLength(1);
            expect(otherTabs((context as FirefoxContext).page as Page)).toHaveLength(1);
          }
          if (after !== null) {
            // It prints itself as soon as it can.
            setTimeout(answer, after);
          }
          const began = performance.now();
          expect(await load(context, 'shop', { pdf: true })).toBe(4);
          expect(performance.now() - began).toBeLessThan(30_000);
          expect(context.worn).toBeNull();
        }
      });
    },
  );

  it.each([
    ['', null],
    ['noopener', null],
    ['noopener', 204],
    ['noopener', 200],
    ['noopener', 'as it is asked'],
    ['', 'as it is asked'],
    ['noopener,width=300,height=300', null],
  ])(
    'is the page’s in a crawl, where the click before also opened a tab (as "%s") whose site answers: %s',
    async (as, status) => {
      answering = status === 'as it is asked';
      await withContext(async (context) => {
        const { otherTabs } = partsOf(context);
        for (let turn = 0; turn < 2; turn += 1) {
          withheld = [];
          const tab = 'job';
          expect(await load(context, `list?as=${as}`, { pdf: true, tab })).toBe(2);
          expect(await load(context, 'shop', { pdf: true, tab, linkOf: `list?as=${as}` })).toBe(4);
          // Closed as it opened, its site asked or not (F280), and reported as it closed.
          expect(otherTabs((context as FirefoxContext).page as Page)).toEqual([]);
          if (status === 204) {
            withheld[0]?.writeHead(204).end();
          } else if (status === 200) {
            setTimeout(answer, 20);
          }
          expect(await load(context, 'more', { pdf: true, tab })).toBe(5);
          expect(context.worn).toBeNull();
        }
      }).finally(() => {
        answering = false;
      });
    },
  );

  it.each([
    ['answer to a consent dialog', 'gone?long', false],
    ['answer to a consent dialog', 'gone?long', true],
    ['answer to a consent dialog', 'more', false],
    ['click on its link', 'gone?long', false],
    ['click on its link', 'gone?long', true],
    ['click on its link', 'more', false],
  ])(
    'is the page’s own after another tab was open (by the %s, then %s, a PDF of the first page too: %s)',
    async (how, next, pdf) => {
      await withContext(async (context) => {
        const tab = 'job';
        const to = '/held-now?isolated';
        const linkOf = `list?to=${to}`;
        const answers = how !== 'click on its link';
        const before = answers ? 'asked' : linkOf;
        expect(await load(context, before, { pdf: true, tab })).toBe(answers ? 4 : 2);
        const firefox = context as FirefoxContext;
        const { otherTabs } = partsOf(context);
        const close = firefox.closeOtherTabs.bind(firefox);
        const began = once(told, 'began').then(() => true);
        let printing: boolean | null = null;
        Object.assign(context, {
          closeOtherTabs: async () => {
            if (otherTabs(firefox.page as Page)?.length !== 0) {
              printing ??= await Promise.race([began, sleep(5_000, false)]);
            }
            await close();
          },
        });
        const first = answers
          ? await load(context, `asks?to=${to}`, { pdf, tab, answers })
          : await load(context, 'shop', { pdf, tab, linkOf });
        // Else nothing is checked here.
        expect(printing).toBe(true);
        expect(first).toBe(pdf ? 4 : null);
        expect(await load(context, next, { pdf: true, tab })).toBe(next === 'more' ? 5 : null);
      });
    },
  );

  it.each([
    ['as it is given them', 'on-key'],
    ['once its script ended', 'on-key?then'],
    ['just after', 'on-key?later'],
  ])(
    'is none, where the page keeps the keys and prints itself %s (F445)',
    async (_what, address) => {
      await withContext(async (context) => {
        expect(await click(context, address, true)).toBeNull();
        expect(context.worn).toBe(AWAITED);
      });
    },
  );

  it.each(['', 'noopener', 'noopener,width=300,height=300'])(
    'is the page’s in a flow whose page opened a tab (as "%s")',
    async (as) => {
      await withContext(async (context) => {
        expect(await click(context, `opens?as=${encodeURIComponent(as)}`, true)).toBe(4);
        expect(context.worn).toBeNull();
      });
    },
  );

  it('is heard of in no number a window counts out, in a frame neither, nor in any world of a page', async () => {
    const seen: unknown[] = [];
    for (const pdf of [false, true]) {
      await withContext(async (context) => {
        await load(context, 'counts', { pdf });
        const { page: tab } = context as unknown as { page: Page };
        for (const target of [
          'http://print.localhost/counts',
          'data:text/html,<iframe src="http://print.localhost/counts" width=600 height=400></iframe>',
        ]) {
          await tab.goto(target);
          const frame = tab.frames().at(-1) ?? tab.mainFrame();
          await frame.click('body');
          if (pdf) {
            // As just before the keys of a print.
            await tab.evaluate(LISTEN_TO_PRINT);
          }
          for (const key of ['x', 'p', 'x', 'p', 'p', 'x']) {
            await tab.keyboard.press(key);
          }
          await frame.evaluate('new Promise((done) => setTimeout(done, 300))');
          const found = JSON.parse((await frame.getAttribute('body', 'data-found')) ?? '[]') as [
            string,
            string,
            ...number[],
          ][];
          expect(found).toHaveLength(12);
          // How far each number went on since the key before.
          seen.push(
            found
              .slice(1)
              .map(([type, key, ...numbers], nth) => [
                type,
                key,
                ...numbers.map((number, kind) => number - Number(found[nth]?.[kind + 2])),
              ]),
          );
        }
      });
    }
    const [top, framed, topHeard, framedHeard] = seen;
    expect(topHeard).toEqual(top);
    expect(framedHeard).toEqual(framed);
    await withContext(async (context) => {
      asked = [];
      await click(context, 'worlds', true, 2);
      const said = (where: string) =>
        `/told-of?where=${where}&names=print%2Conafterprint%2Conbeforeprint`;
      // Its frames may hear of the page's print as well, and say the same then. No other tab does.
      const frames = ['foreign', 'frame', 'rewritten'].map((as) => said(`printed-${as}`));
      const told = asked.filter((what) => what.startsWith('/told-of') && !frames.includes(what));
      const worlds = ['anew', 'foreign', 'frame', 'noopener', 'popup', 'rewritten', 'top'];
      expect(told.sort()).toEqual([...worlds, 'printed-top'].map(said).sort());
    });
  });
});
