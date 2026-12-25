// Runs inside the browser-chromium container; tests/e2e/smoke.sh pipes it to
// node. A page that opens a link to an app, by itself or by a click, starts
// no other program: the persona's own browser stays the only one.
//
// The page is this script's: it is the proxy of the context as well, and
// answers every request itself, so nothing leaves the container.
import { randomBytes, randomUUID } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { createServer } from 'node:http';

const origin = `http://127.0.0.1:${process.env.SIDECAR_PORT ?? '8090'}`;
const token = process.env.SIDECAR_TOKEN ?? '';
/** How long after a link the programs are looked at: a browser is there within one second. */
const WATCHED_MS = 6000;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Asks the sidecar; an answer that is no success is an error. */
async function send(method, path, body) {
  const response = await fetch(new URL(path, origin), {
    method,
    headers: {
      'x-kage-sidecar-token': token,
      ...(body === undefined ? {} : { 'content-type': 'application/json' }),
    },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(60_000),
  });
  if (!response.ok) {
    throw new Error(`${method} ${path} answered ${response.status}: ${await response.text()}`);
  }
  return response;
}

const call = async (method, path, body) => (await send(method, path, body)).text();

/** Runs a flow, and lets it act when it asks in a line of its answer (F388). */
async function runFlow(contextId, body) {
  const path = `/v1/contexts/${contextId}/flow`;
  const { body: answer } = await send('POST', path, body);
  let unread = '';
  for await (const part of answer.pipeThrough(new TextDecoderStream())) {
    const lines = (unread + part).split('\n');
    unread = lines.pop();
    for (const line of lines) {
      const event = JSON.parse(line);
      if (event.type === 'acts') {
        await call('POST', `${path}/permit`, { permit: event.permit });
      }
    }
  }
}

/** Every process of the container, by its id: its command line as one string. */
function processes() {
  const found = new Map();
  for (const entry of readdirSync('/proc')) {
    if (/^\d+$/.test(entry)) {
      try {
        found.set(
          Number(entry),
          readFileSync(`/proc/${entry}/cmdline`, 'utf8').replaceAll('\0', ' ').trim(),
        );
      } catch {
        // The process ended between the listing and the read.
      }
    }
  }
  return found;
}

/** The browsers: each is one process that is no `--type=` of another, nor its crash handler. */
const browsers = () =>
  [...processes()].filter(
    ([, command]) => /^\S*\/chrome( |$)/.test(command) && !/ --type=/.test(command),
  );

/** What the page heard since the last look, as it told this script. */
const told = [];
const links = {
  mailto: 'mailto:someone@shop.example',
  tel: 'tel:+4930123',
  app: 'zoommtg://join.example/join',
};
const site = createServer((request, response) => {
  const url = new URL(request.url ?? '/', 'http://links.kage.test');
  if (url.pathname === '/told') {
    told.push(url.searchParams.get('what'));
    response.writeHead(204).end();
    return;
  }
  const link = links[url.pathname.slice(1)];
  response.writeHead(link === undefined ? 404 : 200, { 'content-type': 'text/html' });
  response.end(
    link === undefined
      ? ''
      : `<!doctype html><title>Links</title><p><a id="link" href="${link}">Open</a></p><script>
const tell = (what) => navigator.sendBeacon('/told?what=' + what);
document.getElementById('link').addEventListener('click', () => tell('clicked'));
if (${url.searchParams.has('itself')}) {
  addEventListener('load', () => setTimeout(() => { tell('opened'); location.href = ${JSON.stringify(link)}; }, 200));
}
</script>`,
  );
});
await new Promise((resolve) => site.listen(0, '127.0.0.1', resolve));

const generated = JSON.parse(
  await call('POST', '/v1/personas/generate', {
    seed: randomBytes(32).toString('hex'),
    claimed_os: 'linux',
    languages: ['en-GB', 'en'],
    generator: null,
  }),
);

/** Opens the link in a context of its own and adds the browsers that ran besides the persona's. */
async function watch(name, itself, strangers) {
  const personaId = randomUUID();
  const opened = JSON.parse(
    await call('POST', '/v1/contexts', {
      persona_id: personaId,
      fingerprint: generated.fingerprint,
      proxy: {
        server: `http://127.0.0.1:${site.address().port}`,
        username: 'smoke',
        password: 'smoke-test-only',
      },
      locale: 'en-GB',
      languages: ['en-GB', 'en'],
      timezone: 'Europe/London',
      geolocation: null,
      screen: generated.summary.screen,
      profile_dir: `personas/${personaId}`,
    }),
  );
  try {
    const own = browsers().map(([, command]) => command);
    if (own.length !== 1) {
      throw new Error(`${own.length} browsers run for one context`);
    }
    told.length = 0;
    let watching = true;
    const watched = (async () => {
      while (watching) {
        for (const [, command] of browsers()) {
          // What the persona's browser is about to start has its command
          // line for a moment, until it becomes the other program.
          if (!own.includes(command)) {
            strangers.add(command);
          }
        }
        await sleep(50);
      }
    })();
    const page = `http://links.kage.test/${name}`;
    const capture = {
      dom: false,
      raw: false,
      xhr: null,
      console: false,
      screenshot: null,
      pdf: null,
    };
    try {
      if (itself) {
        await call('POST', `/v1/contexts/${opened.context_id}/navigate`, {
          url: `${page}?itself`,
          wait: { until: 'load' },
          capture,
        });
      } else {
        await runFlow(opened.context_id, {
          actions: [
            { action: 'goto', url: page },
            { action: 'click', selector: '#link' },
          ],
          capture,
        });
      }
      await sleep(WATCHED_MS);
    } finally {
      watching = false;
      await watched;
    }
    // Without this the check would pass where no link was opened.
    const did = itself ? 'opened' : 'clicked';
    if (!told.includes(did)) {
      throw new Error(`the page of ${name} never said that its link was ${did}`);
    }
  } finally {
    await call('DELETE', `/v1/contexts/${opened.context_id}`);
  }
}

const seen = [];
for (const name of Object.keys(links)) {
  for (const itself of [true, false]) {
    const link = `${name}, ${itself ? 'by itself' : 'clicked'}`;
    const strangers = new Set();
    let failure = null;
    try {
      await watch(name, itself, strangers);
    } catch (error) {
      failure = error;
    }
    if (strangers.size > 0 || failure !== null) {
      process.stderr.write(
        `FAIL: ${link}: other programs: ${JSON.stringify([...strangers])}; ${String(failure)}\n`,
      );
      process.exit(1);
    }
    seen.push(link);
  }
}
process.stdout.write(`no other program after a link: ${seen.join('; ')}\n`);
process.exit(0);
