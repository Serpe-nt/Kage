/**
 * Records what the pinned Camoufox sends for what a page's markup asks for
 * (F489 of docs/02-plan.md): stylesheets, scripts, modules, images, fonts and
 * the icon, from the page's own origin, another of its site and another site,
 * with a cookie and without, the first time and from the cache with a
 * condition. Of each request: its headers in their order, the priority of its
 * HTTP/2 frame, its connection, and its place among the others.
 *
 *   node dist/testing/capture-assets-bin.js --out <file> [--client <program>]
 *
 * With `--client`, `<program>` visits the pages in the browser's place: it
 * is started once a round with the proxy's address and the authority's file,
 * and answers each address it reads with the same line once it is done.
 *
 * `scripts/capture-browser-assets.sh` calls it. The sites are servers of this
 * process on loopback, reached through the test proxy that relays nothing
 * else.
 */
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import http, { type IncomingMessage, type ServerResponse } from 'node:http';
import http2, { type Http2ServerRequest, type Http2ServerResponse } from 'node:http2';
import net, { type AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import tls from 'node:tls';

import { startTestProxy, type TestProxy } from '@kage/engine-core/testing';

import { captureBrowser, certificate, type CaptureBrowser } from './capture-site.js';

type Line = readonly [string, string];

/** Each round is a browser of its own, on a new profile. */
const ROUNDS = 3;
/** Longer than an asset stays fresh, and than the icon waits. */
const SETTLE_MS = 3_000;

/** The page's own origin, another origin of its site, and another site. */
type Role = 'own' | 'near' | 'far';
interface Site extends Readonly<Record<Role, string>> {
  /** Whether the page sets a cookie, for its whole site. */
  readonly cookie: boolean;
}

const SITES: Readonly<Record<string, Site>> = {
  bare: {
    own: 'https://www.bare.test',
    near: 'https://static.bare.test',
    far: 'https://cdn.other.test',
    cookie: false,
  },
  cookie: {
    own: 'https://www.kage.test',
    near: 'https://static.kage.test',
    far: 'https://cdn.elsewhere.test',
    cookie: true,
  },
  // Offered HTTP/1.1 only.
  http1: {
    own: 'https://www.h1.test',
    near: 'https://static.h1.test',
    far: 'https://cdn.h1.example.test',
    cookie: true,
  },
  plain: {
    own: 'http://www.plain.test',
    near: 'http://static.plain.test',
    far: 'http://cdn.other-plain.test',
    cookie: true,
  },
};

/** `$` stands for the address. Every tag is there once for each {@link Role}. */
const HEAD: Readonly<Record<string, string>> = {
  'preload_style.css': '<link rel="preload" as="style" href="$">',
  'preload_script.js': '<link rel="preload" as="script" href="$">',
  'preload_image.svg': '<link rel="preload" as="image" href="$">',
  'preload_font.woff2': '<link rel="preload" as="font" type="font/woff2" crossorigin href="$">',
  'preload_module.js': '<link rel="modulepreload" href="$">',
  'style.css': '<link rel="stylesheet" href="$">',
  'style_print.css': '<link rel="stylesheet" media="print" href="$">',
  'style_cors.css': '<link rel="stylesheet" crossorigin href="$">',
  'style_high.css': '<link rel="stylesheet" fetchpriority="high" href="$">',
  'style_low.css': '<link rel="stylesheet" fetchpriority="low" href="$">',
  'style_moved.css': '<link rel="stylesheet" href="$">',
  'style_moved_away.css': '<link rel="stylesheet" href="$">',
  'script.js': '<script src="$"></script>',
  'script_defer.js': '<script defer src="$"></script>',
  'script_async.js': '<script async src="$"></script>',
  'script_cors.js': '<script crossorigin src="$"></script>',
  'script_credentials.js': '<script crossorigin="use-credentials" src="$"></script>',
  'script_high.js': '<script fetchpriority="high" src="$"></script>',
  'script_low.js': '<script fetchpriority="low" src="$"></script>',
  'script_moved.js': '<script src="$"></script>',
  'script_moved_away.js': '<script src="$"></script>',
  'module.js': '<script type="module" src="$"></script>',
  'module_async.js': '<script type="module" async src="$"></script>',
};
const BODY: Readonly<Record<string, string>> = {
  'image.svg': '<img src="$">',
  'image_lazy.svg': '<img loading="lazy" src="$">',
  'image_cors.svg': '<img crossorigin src="$">',
  'image_high.svg': '<img fetchpriority="high" src="$">',
  'image_low.svg': '<img fetchpriority="low" src="$">',
  'image_moved.svg': '<img src="$">',
  'image_moved_away.svg': '<img src="$">',
  'script_body.js': '<script src="$"></script>',
  'script_body_defer.js': '<script defer src="$"></script>',
};
const ROLES: readonly Role[] = ['own', 'near', 'far'];

const tagsOf = (tags: Readonly<Record<string, string>>, site: Site): string =>
  Object.entries(tags)
    .flatMap(([file, tag]) => ROLES.map((role) => tag.replace('$', `${site[role]}/${file}`)))
    .join('\n');

/** Asked for by the stylesheet `style.css` of the page's own origin. */
const sheetOf = (site: Site): string =>
  [
    '@import "/imported.css";',
    ...ROLES.map(
      (role) => `@font-face { font-family: ${role}; src: url("${site[role]}/font.woff2"); }
.${role} { font-family: ${role}; background-image: url("${site[role]}/background.svg"); }`,
    ),
  ].join('\n');

/** The addresses a page of `kinds` asks for beside those of its tags. */
const BESIDE = [
  ...['imported.css', 'inserted.js', 'inserted.svg', 'icon.svg', 'fetch.json', 'xhr.json'],
  ...['font.woff2', 'background.svg'],
];

const PAGES: Readonly<Record<string, (site: Site) => string>> = {
  // Every kind there is.
  kinds: (site) => `<!doctype html><html><head><title>kinds</title>
${tagsOf(HEAD, site)}
<link rel="icon" href="/icon.svg">
</head><body>
${ROLES.map((role) => `<p class="${role}">text</p>`).join('')}
${tagsOf(BODY, site)}
<script>
document.head.append(Object.assign(document.createElement('script'), { src: '/inserted.js' }));
new Image().src = '/inserted.svg';
fetch('/fetch.json');
const xhr = new XMLHttpRequest();
xhr.open('GET', '/xhr.json');
xhr.send();
</script>
</body></html>`,
  // An ordinary one, whose requests show the order. It names no icon.
  ordinary: ({ near }) => `<!doctype html><html><head><title>ordinary</title>
<link rel="stylesheet" href="/o1.css">
<script src="/o2.js"></script>
<script defer src="/o3.js"></script>
<link rel="stylesheet" href="${near}/o4.css">
<script async src="/o5.js"></script>
<script type="module" src="/o6.js"></script>
<script src="${near}/o7.js"></script>
</head><body>
<img src="/o8.svg">
<script src="/o9.js"></script>
<img src="${near}/o10.svg">
</body></html>`,
};

/** The media type and the body of an asset, by the end of its name. */
const FILES: Readonly<Record<string, readonly [string, string]>> = {
  css: ['text/css', 'p { color: #111; }'],
  js: ['text/javascript', 'window.loaded = 1;'],
  json: ['application/json', '{}'],
  svg: ['image/svg+xml', '<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"/>'],
  ico: ['image/svg+xml', '<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"/>'],
  // No font: what is asked for is all that counts here.
  woff2: ['font/woff2', 'none'],
};

/** Everything a request must bring again to be answered `304`. */
const VALIDATORS = {
  etag: '"e-1"',
  'last-modified': new Date(Date.now() - 200 * 86_400_000).toUTCString(),
};

/** The priority of a stream, as RFC 7540 has it in a frame. */
interface FramePriority {
  readonly exclusive: boolean;
  readonly depends_on: number;
  readonly weight: number;
}

/**
 * Reads what a browser sends on an HTTP/2 connection for the frames no
 * library shows: the priority in a `HEADERS` frame, and the frames that
 * change one later.
 */
class FrameReader {
  readonly priorities = new Map<number, FramePriority>();
  /** `PRIORITY` and `PRIORITY_UPDATE` frames, by the stream each is about. */
  readonly later = new Map<number, string[]>();
  private left = Buffer.alloc(0);
  private opened = false;

  push(chunk: Buffer): void {
    this.left = Buffer.concat([this.left, chunk]);
    if (!this.opened) {
      // The client's preface.
      if (this.left.length < 24) {
        return;
      }
      this.left = this.left.subarray(24);
      this.opened = true;
    }
    while (this.left.length >= 9) {
      const end = 9 + this.left.readUIntBE(0, 3);
      if (this.left.length < end) {
        return;
      }
      this.frame(
        this.left.readUInt8(3),
        this.left.readUInt8(4),
        this.left.readUInt32BE(5) & 0x7fffffff,
        this.left.subarray(9, end),
      );
      this.left = this.left.subarray(end);
    }
  }

  private frame(type: number, flags: number, stream: number, payload: Buffer): void {
    const priorityAt = (at: number): FramePriority => {
      const parent = payload.readUInt32BE(at);
      return {
        exclusive: parent >= 0x80000000,
        depends_on: parent & 0x7fffffff,
        weight: payload.readUInt8(at + 4) + 1,
      };
    };
    const note = (about: number, text: string) => {
      this.later.set(about, [...(this.later.get(about) ?? []), text]);
    };
    if (type === 0x1 && (flags & 0x20) !== 0) {
      // Behind the length of the padding, where there is any.
      this.priorities.set(stream, priorityAt((flags & 0x8) === 0 ? 0 : 1));
    } else if (type === 0x2) {
      note(stream, `PRIORITY ${JSON.stringify(priorityAt(0))}`);
    } else if (type === 0x10) {
      const about = payload.readUInt32BE(0) & 0x7fffffff;
      note(about, `PRIORITY_UPDATE ${payload.toString('latin1', 4)}`);
    }
  }
}

interface Connection {
  readonly number: number;
  readonly frames: FrameReader;
}

interface Exchange {
  readonly file: string;
  readonly host: string;
  /** Whether a redirect led here. */
  readonly landed: boolean;
  readonly http: string;
  /** `null` over plain http, where the proxy has connections of its own. */
  readonly connection: Connection | null;
  readonly stream: number | null;
  /** Milliseconds since the page was answered. */
  readonly after_ms: number;
  readonly status: number;
  readonly headers: readonly Line[];
}

interface Visit {
  readonly site: string;
  readonly page: string;
  readonly again: boolean;
  readonly exchanges: Exchange[];
  answered: number;
}

/** What each round saw, visit by visit. */
const rounds: Visit[][] = [];
let visit: Visit | undefined;
/** By the port their requests come from at the servers behind them. */
const connections = new Map<number, Connection>();

function answer(
  request: IncomingMessage | Http2ServerRequest,
  response: ServerResponse | Http2ServerResponse,
): void {
  request.resume();
  const now = performance.now();
  const authority = request.headers[':authority'] ?? request.headers.host;
  const host = String(authority).split(':')[0] ?? '';
  const url = new URL(request.url ?? '/', `http://${host}`);
  const file = url.pathname.slice(1);
  const landed = url.search === '?landed';
  const site = visit === undefined ? undefined : SITES[visit.site];
  const reply = (status: number, headers: Readonly<Record<string, string>>, body = '') => {
    (response as ServerResponse).writeHead(status, headers);
    (response as ServerResponse).end(body);
    return status;
  };
  if (visit === undefined || site === undefined) {
    reply(404, {});
    return;
  }
  const page = PAGES[file];
  if (page !== undefined) {
    visit.answered = now;
    reply(
      200,
      {
        'content-type': 'text/html',
        'cache-control': 'no-store',
        ...(site.cookie
          ? { 'set-cookie': `visitor=7; Max-Age=86400; Domain=${host.replace(/^www\./, '')}` }
          : {}),
      },
      page(site),
    );
    return;
  }
  const lines: Line[] = [];
  for (let at = 0; at < request.rawHeaders.length; at += 2) {
    lines.push([request.rawHeaders[at] ?? '', request.rawHeaders[at + 1] ?? '']);
  }
  const status = (() => {
    const { origin } = request.headers;
    const allowed =
      origin === undefined
        ? {}
        : { 'access-control-allow-origin': origin, 'access-control-allow-credentials': 'true' };
    const body = FILES[path.extname(file).slice(1)];
    if (body === undefined) {
      return reply(404, {});
    }
    if (file.includes('_moved') && !landed) {
      const to = file.includes('_away') ? site.near : '';
      return reply(302, {
        ...allowed,
        location: `${to}/${file}?landed`,
        'cache-control': 'no-store',
      });
    }
    const headers = { ...allowed, ...VALIDATORS, 'cache-control': 'max-age=1' };
    const [type, text] = body;
    return request.headers['if-none-match'] === undefined &&
      request.headers['if-modified-since'] === undefined
      ? reply(
          200,
          { ...headers, 'content-type': type },
          file === 'style.css' && host === new URL(site.own).hostname ? sheetOf(site) : text,
        )
      : reply(304, headers);
  })();
  const stream = 'stream' in request ? request.stream : undefined;
  const from = stream === undefined ? request.socket.remotePort : stream.session?.socket.remotePort;
  visit.exchanges.push({
    file,
    host,
    landed,
    http: request.httpVersion,
    connection: connections.get(from ?? 0) ?? null,
    stream: stream?.id ?? null,
    after_ms: Math.round(now - visit.answered),
    status,
    headers: lines,
  });
}

/** `program` in the browser's place. */
const clientOf = (program: string, ca: string, through: TestProxy): CaptureBrowser => ({
  async session(visits) {
    const address = new URL(through.server);
    address.username = through.username;
    address.password = through.password;
    const child = spawn(program, [address.href, ca], { stdio: ['pipe', 'pipe', 'inherit'] });
    const ended = once(child, 'exit');
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
    await visits(async (url) => {
      child.stdin.write(`${url}\n`);
      const line = await lines.next();
      if (line.value !== url) {
        throw new Error(`${url}: the client ended or said something else`);
      }
    });
    child.stdin.end();
    await ended;
  },
  version: () => path.basename(program),
  close: () => Promise.resolve(),
});

const option = (name: string): string | undefined =>
  process.argv.includes(name) ? process.argv[process.argv.indexOf(name) + 1] : undefined;
const outFile = option('--out');
const client = option('--client');
if (outFile === undefined) {
  throw new Error('missing --out');
}
const hostOf = (origin: string): string => new URL(origin).hostname;
const secure = [
  ...new Set(
    Object.values(SITES).flatMap((site) =>
      ROLES.map((role) => site[role])
        .filter((origin) => origin.startsWith('https:'))
        .map(hostOf),
    ),
  ),
];
const root = mkdtempSync(path.join(tmpdir(), 'kage-capture-assets-'));
const { key, cert, ca } = await certificate(root, secure);

const listening = async (server: net.Server): Promise<number> => {
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  return (server.address() as AddressInfo).port;
};
const plain = http.createServer(answer);
// Node closes a connection nobody used for 5 s, and a browser opens another.
plain.keepAliveTimeout = 0;
const h2 = http2.createServer(answer);
const ports = { plain: await listening(plain), h2: await listening(h2) };
// TLS ends here, and what the browser wrote goes on to the servers as it is,
// past a reader of its frames.
const front = tls.createServer(
  {
    key,
    cert,
    ALPNCallback: ({ servername, protocols }) =>
      protocols.includes('h2') && !/(^|\.)h1\./.test(servername) ? 'h2' : 'http/1.1',
  },
  (socket) => {
    const isHttp2 = socket.alpnProtocol === 'h2';
    const frames = new FrameReader();
    const behind = net.connect(isHttp2 ? ports.h2 : ports.plain, '127.0.0.1', () => {
      connections.set(behind.localPort ?? 0, { number: connections.size + 1, frames });
      socket.on('data', (chunk: Buffer) => {
        if (isHttp2) {
          frames.push(chunk);
        }
        behind.write(chunk);
      });
      socket.on('end', () => behind.end());
      behind.pipe(socket);
    });
    socket.on('error', () => behind.destroy());
    behind.on('error', () => socket.destroy());
    socket.on('close', () => behind.destroy());
  },
);
const frontPort = await listening(front);
const proxy = await startTestProxy({
  httpPort: ports.plain,
  tunnels: Object.fromEntries(secure.map((host) => [`${host}:443`, frontPort])),
});

let version = '';
try {
  for (let round = 0; round < ROUNDS; round += 1) {
    const seen: Visit[] = [];
    rounds.push(seen);
    const home = path.join(root, `round-${String(round)}`);
    mkdirSync(home);
    const browser =
      client === undefined ? await captureBrowser(home, ca, proxy) : clientOf(client, ca, proxy);
    try {
      await browser.session(async (open) => {
        // Never the same address twice in a row: that would be a reload.
        for (const again of [false, true]) {
          for (const [site, { own }] of Object.entries(SITES)) {
            for (const page of Object.keys(PAGES)) {
              visit = { site, page, again, exchanges: [], answered: 0 };
              seen.push(visit);
              await open(`${own}/${page}`);
              await sleep(SETTLE_MS);
            }
          }
        }
      });
      version = browser.version();
    } finally {
      visit = undefined;
      await browser.close();
    }
  }
} finally {
  await proxy.stop();
  for (const server of [front, h2, plain]) {
    server.close();
  }
  rmSync(root, { recursive: true, force: true });
}

/** Lines most requests have with the same value: there, the name alone. */
const USUAL = ['user-agent', 'accept-language', 'te'];
const usual = Object.fromEntries(
  USUAL.map((name) => [
    name,
    rounds[0]?.[0]?.exchanges[0]?.headers.find(([header]) => header === name)?.[1] ?? '',
  ]),
);
const written = ([name, value]: Line): string =>
  usual[name.toLowerCase()] === value ? name : `${name}: ${value}`;

const keyOf = ({ file, host, landed }: Exchange): string =>
  `${host}/${file}${landed ? '?landed' : ''}`;
const priorityOf = ({ connection, stream }: Exchange) => ({
  frame: connection?.frames.priorities.get(stream ?? 0) ?? null,
  later: connection?.frames.later.get(stream ?? 0) ?? [],
});
/** What of a request is the same in every round. */
const steady = (entry: Exchange) => ({
  asset: keyOf(entry),
  http: entry.http,
  status: entry.status,
  ...priorityOf(entry),
  headers: entry.headers.map(written),
});
/** Where a request came in a round: its connection, counted from the visit's first, too. */
const placeOf = (entries: readonly Exchange[], entry: Exchange) => {
  const order = [...new Set(entries.map(({ connection }) => connection))];
  return {
    asset: keyOf(entry),
    connection: entry.connection === null ? null : order.indexOf(entry.connection) + 1,
    stream: entry.stream,
    after_ms: entry.after_ms,
  };
};

const expected = (page: string, site: Site): string[] =>
  page === 'kinds'
    ? [
        ...[...Object.keys(HEAD), ...Object.keys(BODY)].flatMap((file) =>
          ROLES.map((role) => `${hostOf(site[role])}/${file}`),
        ),
        ...BESIDE.map((file) => `${hostOf(site.own)}/${file}`),
      ]
    : [`${hostOf(site.own)}/favicon.ico`];

const visits = (rounds[0] ?? []).map(({ site, page, again }, index) => {
  const seen = rounds.map((round) => round[index]?.exchanges ?? []);
  const requests = new Map<string, string>();
  const differs: string[] = [];
  for (const entry of seen.flat()) {
    const line = JSON.stringify(steady(entry));
    const known = requests.get(keyOf(entry));
    if (known === undefined) {
      requests.set(keyOf(entry), line);
    } else if (known !== line) {
      // Another round, or the same asset asked for twice.
      differs.push(line);
    }
  }
  const asked = [...requests.keys()];
  const about = SITES[site];
  const never =
    about === undefined ? [] : expected(page, about).filter((one) => !asked.includes(one));
  const list = (lines: readonly string[]) =>
    `[\n${lines.map((line) => `   ${line}`).join(',\n')}\n  ]`;
  return `{
  "site": ${JSON.stringify(site)}, "page": ${JSON.stringify(page)}, "again": ${String(again)},
  "never_asked": ${JSON.stringify(never)},
  "requests": ${list([...requests.values()])},
  "differs": ${list([...new Set(differs)])},
  "rounds": ${list(seen.map((entries) => JSON.stringify(entries.map((entry) => placeOf(entries, entry)))))}
 }`;
});
const head = JSON.stringify({
  engine: client === undefined ? 'firefox' : 'kage',
  browser_version: version,
  recorded: new Date().toISOString().slice(0, 10),
  os: 'windows',
  usual,
}).slice(1, -1);
writeFileSync(outFile, `{${head}, "visits": [\n ${visits.join(',\n ')}\n]}\n`);
process.stdout.write(
  `${String(rounds.flat().reduce((sum, { exchanges }) => sum + exchanges.length, 0))} requests of ${String(rounds.length)} rounds\n`,
);
process.exit(0);
