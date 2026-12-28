/**
 * Where a Firefox persona's window is, on the real Camoufox (F298): what a
 * page reads of the window's place and size, and where its mouse events say
 * they happened, are one window's, in the page and in a frame of it, and in
 * a window the page opens. It begins below the claimed system's menu bar. A part
 * of the parity suite's Firefox side, in a file of its own. It needs the
 * pinned Camoufox build and Xvfb (`just setup-camoufox`) and a user that is
 * not root.
 */
import { mkdtemp } from 'node:fs/promises';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { CaptureOptions, ClaimedOs, FlowEvent, FlowRequest } from '@kage/contract';
import {
  ArtifactWriter,
  silentLog,
  type Engine,
  type FingerprintDocument,
} from '@kage/engine-core';
import { removeTempFolder, startTestProxy } from '@kage/engine-core/testing';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { MENU_BAR_HEIGHT, TASKBAR_HEIGHT, createEngine, generatedOf } from './index.js';

/** What one window, the page's or its frame's, says at its first mouse movement. */
interface Reading {
  readonly position: readonly [number, number];
  /** Where the content begins on the screen. */
  readonly content: readonly [number, number];
  readonly outer: readonly [number, number];
  readonly inner: readonly [number, number];
  readonly screen: readonly [number, number];
  /** What of the screen is free for windows, and where that begins. */
  readonly free: readonly [number, number];
  readonly from: readonly [number, number];
  /** Where the window was as the document's first script ran. */
  readonly first: readonly [number, number];
  /** The mouse on the screen and in the content. */
  readonly mouse: readonly [number, number];
  readonly client: readonly [number, number];
  /** Where the page's frame begins in it; `null` in the frame itself. */
  readonly frame: readonly [number, number] | null;
}

/** What every window here reads of itself. */
const READ = `const first = [screenX, screenY];
const read = () => ({
  first, position: [screenX, screenY], content: [mozInnerScreenX, mozInnerScreenY],
  outer: [outerWidth, outerHeight], inner: [innerWidth, innerHeight],
  screen: [screen.width, screen.height],
  free: [screen.availWidth, screen.availHeight], from: [screen.availLeft, screen.availTop],
});
const report = (name, more) =>
  fetch('/report?' + name, { method: 'POST', body: JSON.stringify({ ...read(), ...more }) });`;

/** The page and, with `?frame`, the frame in it: each reports once, at a person's first movement in it. */
const page = (
  framed: boolean,
) => `<!doctype html><meta charset=utf-8><script>${READ}</script><title>place</title>
<body style="margin:0"><p id=here style="height:60px">here</p>
${framed ? '' : '<iframe id=frame src="/?frame" width=300 height=200></iframe>'}
<script>
addEventListener('mousemove', (event) => {
  if (!event.isTrusted) return;
  const frame = document.getElementById('frame');
  const box = frame?.getBoundingClientRect();
  report('${framed ? 'frame' : 'page'}', {
    mouse: [event.screenX, event.screenY], client: [event.clientX, event.clientY],
    frame: box ? [box.left + frame.clientLeft, box.top + frame.clientTop] : null,
  });
}, { once: true });
</script>`;

/** A page whose button gives it the whole screen, and takes it back: it reports when its size has settled. */
const WHOLE_PAGE = `<!doctype html><meta charset=utf-8><title>whole</title>
<button id=go style="font-size:40px">the whole screen</button><p id=done></p>
<script>
${READ}
const say = (name) => report(name).then(() => { done.innerHTML += '<i id=' + name + '>' + name + '</i>'; });
let settled;
addEventListener('resize', () => {
  clearTimeout(settled);
  settled = setTimeout(() => say(document.fullscreenElement ? 'whole' : 'back'), 700);
});
go.onclick = () => document.fullscreenElement
  ? document.exitFullscreen() : document.documentElement.requestFullscreen();
say('before');
</script>`;

/**
 * A page with buttons that open a window: at a place, at one behind a menu
 * bar, at a side alone, and without a place. It reports where that window says it is in the very
 * next line, and half a second later.
 */
const OPENER = `<!doctype html><meta charset=utf-8><title>opener</title>
<button id=placed style="font-size:40px">at a place</button>
<button id=high style="font-size:40px">at the top</button>
<button id=side style="font-size:40px">at a side</button>
<button id=plain style="font-size:40px">anywhere</button><p id=done></p>
<script>
for (const [button, at] of [
  [placed, ',left=300,top=200'], [high, ',left=300,top=5'], [side, ',left=300'], [plain, ''],
]) {
  button.onclick = () => {
    const opened = open('/opened?' + button.id, '_blank', 'popup,width=500,height=400' + at);
    const first = [opened.screenX, opened.screenY];
    setTimeout(() => fetch('/report?opener-' + button.id, {
      method: 'POST', body: JSON.stringify({ first, position: [opened.screenX, opened.screenY] }),
    }), 500);
  };
}
new BroadcastChannel('opened').onmessage = ({ data }) => { done.innerHTML += '<i id=' + data + '>-</i>'; };
</script>`;

/** The window it opens: it reports once its first script ran and its size has settled. */
const OPENED = `<!doctype html><meta charset=utf-8><script>${READ}
setTimeout(async () => {
  const name = location.search.slice(1);
  await report(name);
  new BroadcastChannel('opened').postMessage('was-' + name);
}, 1000);
</script><title>opened</title>`;

const NO_CAPTURE: CaptureOptions = {
  dom: false,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: null,
};

// Room for a slow shared runner.
describe('where the window of a persona is (F298)', { timeout: 180_000 }, () => {
  let server: Server;
  let proxy: Awaited<ReturnType<typeof startTestProxy>>;
  let root = '';
  let engine: Engine;
  let port = 0;
  let readings = new Map<string, Reading>();
  let arrived: () => void = () => undefined;

  beforeAll(async () => {
    server = createServer((request, response) => {
      const url = new URL(request.url ?? '/', 'http://localhost');
      if (url.pathname === '/report') {
        const chunks: Buffer[] = [];
        request.on('data', (chunk: Buffer) => chunks.push(chunk));
        request.on('end', () => {
          readings.set(
            url.search.slice(1),
            JSON.parse(Buffer.concat(chunks).toString()) as Reading,
          );
          response.end();
          arrived();
        });
        return;
      }
      const html =
        new Map([
          ['/', page(url.searchParams.has('frame'))],
          ['/whole', WHOLE_PAGE],
          ['/opener', OPENER],
          ['/opened', OPENED],
        ]).get(url.pathname) ?? null;
      response.writeHead(html === null ? 404 : 200, {
        'content-type': 'text/html; charset=utf-8',
      });
      response.end(html ?? '');
    });
    await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
    port = (server.address() as AddressInfo).port;
    proxy = await startTestProxy({ httpPort: port });
    root = await mkdtemp(path.join(tmpdir(), 'kage-place-firefox-'));
    engine = await createEngine({
      personasDir: path.join(root, 'personas'),
      gl: 'llvmpipe',
      selftestPages: [],
      log: silentLog,
    });
  }, 120_000);

  afterAll(async () => {
    try {
      await engine.close();
      await proxy.stop();
      server.closeAllConnections();
      server.close();
    } finally {
      await removeTempFolder(root);
    }
  }, 120_000);

  const generate = async (
    claimed_os: ClaimedOs,
    width: number,
    height: number,
    seed = 'ab'.repeat(32),
  ) =>
    (
      await engine.generatePersona({
        seed,
        claimed_os,
        languages: ['de-DE', 'de'],
        generator: 'camoufox-js',
        screen: { min_width: width, max_width: width, min_height: height, max_height: height },
      })
    ).fingerprint as FingerprintDocument;

  /** A persona whose device was recorded with its window away from the origin: the others prove nothing. */
  const recordedElsewhere = async (os: ClaimedOs, width: number, height: number) => {
    for (let n = 0; n < 100; n += 1) {
      const document = await generate(os, width, height, n.toString(16).padStart(64, '0'));
      if (generatedOf(document).config['window.screenX'] !== 0) {
        return document;
      }
    }
    throw new Error(`no ${os} device of ${width}x${height} has its window away from the origin`);
  };

  /** Runs one flow of a persona, from its start to its end. */
  const run = async (
    document: FingerprintDocument,
    profile: string,
    actions: FlowRequest['actions'],
    reported: Promise<void>,
  ) => {
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint: document,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'de-DE',
      languages: ['de-DE', 'de'],
      timezone: 'Europe/Berlin',
      geolocation: null,
      screen: document.native.screen,
      profile_dir: `personas/${profile}`,
    });
    try {
      const events: FlowEvent[] = [];
      await context.flow(
        { capture: NO_CAPTURE, actions },
        {
          artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
          defaultArtifactPrefix: 'place',
        },
        (event) => events.push(event),
      );
      expect(events.at(-1)).toMatchObject({ type: 'final', ok: true });
      await reported;
    } finally {
      await context.close();
    }
  };

  /** Resolves once so many readings arrived. */
  const arrivals = (count: number) => {
    readings = new Map();
    return new Promise<void>((resolve) => {
      arrived = () => {
        if (readings.size === count) {
          resolve();
        }
      };
    });
  };

  /** Moves the mouse into the page and into its frame, and returns what each said. */
  const read = async (document: FingerprintDocument, profile: string) => {
    await run(
      document,
      profile,
      [
        { action: 'goto', url: `http://fixture.localhost:${String(port)}/` },
        { action: 'hover', selector: '#here' },
        { action: 'hover', selector: '#frame' },
      ],
      arrivals(2),
    );
    const top = readings.get('page');
    const frame = readings.get('frame');
    if (!top?.frame || frame === undefined) {
      throw new Error('the page and its frame did not both report');
    }
    return { top, frame, begins: top.frame };
  };

  /** The window is where the free part of the screen begins, from the first script on, and on the screen. */
  const placed = (os: ClaimedOs, { first, position, from, outer, screen }: Reading) => {
    expect(position).toEqual([0, MENU_BAR_HEIGHT[os]]);
    // The build's own answer about the menu bar, and Kage's number for it.
    expect(from).toEqual(position);
    expect(first).toEqual(position);
    expect(position[1] + outer[1]).toBeLessThanOrEqual(screen[1]);
  };

  /** One window's: the place, the mouse and the size agree, in the page and in its frame. */
  const agree = (os: ClaimedOs, { top, frame, begins }: Awaited<ReturnType<typeof read>>) => {
    placed(os, top);
    for (const axis of [0, 1] as const) {
      // The content begins inside the window that is where it says it is.
      const before = top.content[axis] - top.position[axis];
      expect(before).toBeGreaterThanOrEqual(0);
      expect(before).toBeLessThanOrEqual(top.outer[axis] - top.inner[axis]);
      expect(frame.position[axis]).toBe(top.position[axis]);
      expect(frame.content[axis]).toBeCloseTo(top.content[axis] + begins[axis], 0);
      // A mouse event happened where the content is.
      for (const reading of [top, frame]) {
        expect(reading.mouse[axis] - reading.client[axis]).toBeCloseTo(reading.content[axis], 0);
      }
      // Neither the page nor the window is larger than the screen.
      expect(top.inner[axis]).toBeLessThanOrEqual(top.screen[axis]);
      expect(top.outer[axis]).toBeLessThanOrEqual(top.screen[axis]);
    }
  };

  it.each<[ClaimedOs, number, number]>([
    ['windows', 1600, 900],
    ['windows', 2560, 1440],
    ['macos', 3440, 1440],
  ])('%s, %d x %d: place, mouse and size are one window’s', async (os, width, height) => {
    const document = await recordedElsewhere(os, width, height);
    const reading = await read(document, `${os}-${String(width)}`);
    expect(reading.top.screen).toEqual([width, height]);
    agree(os, reading);
  });

  it('holds from the next start of a persona that ran before with another window', async () => {
    const document = await generate('windows', 1600, 900);
    const generated = generatedOf(document);
    const smaller: FingerprintDocument = {
      ...document,
      generated: {
        ...generated,
        config: { ...generated.config, 'window.outerWidth': 1300, 'window.outerHeight': 700 },
      },
    };
    const before = await read(smaller, 'ran-before');
    expect(before.top.outer).toEqual([1300, 700]);
    // The profile has kept that window; the persona's is another.
    const after = await read(document, 'ran-before');
    expect(after.top.outer).toEqual([1600, 852]);
    agree('windows', after);
  });

  it('moves the window of a persona that ran before without a menu bar once', async () => {
    const document = await generate('macos', 1680, 1050);
    const heights = MENU_BAR_HEIGHT as Record<ClaimedOs, number>;
    const height = heights.macos;
    heights.macos = 0;
    try {
      const { top } = await read(document, 'macos-before');
      expect([top.first, top.position]).toEqual([
        [0, 0],
        [0, 0],
      ]);
    } finally {
      heights.macos = height;
    }
    // From the next start on it is below the bar, and stays there.
    for (let start = 0; start < 2; start += 1) {
      const reading = await read(document, 'macos-before');
      expect(reading.top.position).toEqual([0, 25]);
      agree('macos', reading);
    }
  });

  it.each<[ClaimedOs, number, number]>([
    ['windows', 1600, 900],
    ['macos', 1680, 1050],
  ])(
    '%s, %d x %d: a window recorded over the whole screen ends above the taskbar, at every start',
    async (os, width, height) => {
      const document = await generate(os, width, height);
      const generated = generatedOf(document);
      const recorded = [
        generated.config['window.outerWidth'],
        generated.config['window.outerHeight'],
      ].map(Number);
      expect(recorded[0]).toBeGreaterThanOrEqual(width);
      expect(recorded[1]).toBeGreaterThanOrEqual(height);
      const profile = `${os}-above`;
      // One that is a pixel short of all there is below the menu bar keeps its
      // size: a profile that ran with it is as good as one from before this rule.
      const most = height - MENU_BAR_HEIGHT[os];
      const almost: FingerprintDocument = {
        ...document,
        generated: {
          ...generated,
          config: {
            ...generated.config,
            'window.outerWidth': width,
            'window.outerHeight': most - 1,
          },
        },
      };
      const before = await read(almost, profile);
      expect(before.top.outer).toEqual([width, most - 1]);
      for (let start = 0; start < 2; start += 1) {
        const reading = await read(document, profile);
        expect(reading.top.screen).toEqual([width, height]);
        // The build's own answer about the taskbar, and Kage's number for it.
        expect(reading.top.free).toEqual([width, height - TASKBAR_HEIGHT[os]]);
        expect(reading.top.outer).toEqual(reading.top.free);
        agree(os, reading);
      }
      // A page still gets the whole screen when it asks, and gives it back.
      await run(
        document,
        profile,
        [
          { action: 'goto', url: `http://fixture.localhost:${String(port)}/whole` },
          { action: 'click', selector: '#go' },
          { action: 'wait_for', selector: '#whole' },
          { action: 'click', selector: '#go' },
          { action: 'wait_for', selector: '#back' },
        ],
        arrivals(3),
      );
      const sizes = (name: string) => readings.get(name);
      expect(sizes('whole')).toMatchObject({
        position: [0, 0],
        content: [0, 0],
        outer: [width, height],
        inner: [width, height],
      });
      expect(sizes('back')).toEqual(sizes('before'));
      expect(sizes('back')?.position).toEqual([0, MENU_BAR_HEIGHT[os]]);
      expect(sizes('back')?.outer).toEqual([width, height - TASKBAR_HEIGHT[os]]);
    },
  );

  it.each<[ClaimedOs, number, number]>([
    ['windows', 1920, 1080],
    ['macos', 2560, 1440],
  ])('%s, %d x %d: a window a page opens says where it is', async (os, width, height) => {
    await run(
      await generate(os, width, height),
      `${os}-opened`,
      [
        { action: 'goto', url: `http://fixture.localhost:${String(port)}/opener` },
        { action: 'click', selector: '#placed' },
        { action: 'wait_for', selector: '#was-placed' },
        { action: 'click', selector: '#high' },
        { action: 'wait_for', selector: '#was-high' },
        { action: 'click', selector: '#side' },
        { action: 'wait_for', selector: '#was-side' },
        { action: 'click', selector: '#plain' },
        { action: 'wait_for', selector: '#was-plain' },
      ],
      arrivals(8),
    );
    for (const [name, at] of [
      ['placed', [300, 200]],
      ['high', [300, Math.max(5, MENU_BAR_HEIGHT[os])]],
      ['side', [300, MENU_BAR_HEIGHT[os]]],
      ['plain', [0, MENU_BAR_HEIGHT[os]]],
    ] as const) {
      // To the page that opened it the window is there at once. One that the
      // page places behind the menu bar is moved by the display alone, after
      // Firefox has put it there.
      const seen = readings.get(`opener-${name}`);
      expect(seen?.position, name).toEqual(at);
      if (name !== 'high' || MENU_BAR_HEIGHT[os] === 0) {
        expect(seen?.first, name).toEqual(at);
      }
      const opened = readings.get(name);
      expect(opened, name).toMatchObject({ first: at, position: at });
      // The content is that window's: its toolbar is above it, and no more.
      expect(opened?.content, name).toEqual([
        at[0],
        at[1] + Number(opened?.outer[1]) - Number(opened?.inner[1]),
      ]);
    }
  });
});
