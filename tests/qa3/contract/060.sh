#!/usr/bin/env bash
# try: one sidecar per engine, its caller hangs up during load, dwell, a full-page screenshot, a PDF, a file being saved: then a plain navigate on the same context
# limit: 30m
set -uo pipefail
source "${QA3}/lib.sh"

# No Kage and no world: the sidecar as compose sets it up, on a network with no
# way out, and a client inside its container that is also the persona's proxy
# and the site. So it sees what the site was asked and when the browser let a
# connection go, and it sees the folders of downloads and artifacts itself.
cat > "${OUT}/client.mjs" << 'JS'
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { randomBytes, randomUUID } from 'node:crypto';

const ENGINE = process.env.ENGINE;
const TOKEN = process.env.SIDECAR_TOKEN;
const PORT = Number(process.env.SIDECAR_PORT || 8090);
const HOST = 'site.test:8080';
const SITE = `http://${HOST}`;
const ARTIFACTS = '/var/lib/kage/artifacts/sidecar';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const say = (line) => process.stdout.write(`${line}\n`);
const note = (text) => say(`     ${ENGINE}: ${text}`);
const detail = (text) => say(String(text).slice(0, 2500).replace(/^/gm, '     | '));
function check(what, ok, expected, came, more) {
  say(`${ok ? 'PASS' : 'FAIL'} ${ENGINE}: ${what}: expected ${expected}, came ${came}`);
  if (!ok && more !== undefined) detail(more);
  return ok;
}
const notMet = (what) => say(`NOTMET ${ENGINE}: ${what}`);
const brief = (answer) =>
  JSON.stringify({ status: answer.status, error: answer.error, body: answer.body }, (key, value) =>
    typeof value === 'string' && value.length > 200 ? `${value.slice(0, 200)}...` : value,
  );

// ---- the site, which is the persona's proxy too --------------------------
const asked = []; // { path, at, closedAt, bytes }
const events = []; // { part, e, size }
const count = (part, e) => events.filter((x) => x.part === part && x.e === e).length;
const askedFor = (p) => asked.filter((x) => x.path === p);

const script = (part) => `<script>
const ev = (e) => navigator.sendBeacon('/ev?p=${part}&e=' + e + '&s=' + innerWidth + 'x' + innerHeight);
addEventListener('load', () => ev('loaded'));
addEventListener('resize', () => ev('resize'));
addEventListener('beforeprint', () => ev('beforeprint'));
setInterval(() => ev('ping'), 500);
</script>`;
const html = (title, body) => `<!doctype html><html><head><meta charset="utf-8"><title>${title}</title></head><body>${body}</body></html>`;
const tall = () =>
  Array.from({ length: 1500 }, (_, i) => `<div style="height:10px;font-size:9px;background:hsl(${(i * 47) % 360},70%,${40 + (i % 40)}%)">line ${i} ${randomBytes(48).toString('base64')}</div>`).join('');
const long = () => Array.from({ length: 2000 }, (_, i) => `<p>Paragraph ${i}. ${'A line of words to be printed on paper. '.repeat(4)}</p>`).join('');

const site = http.createServer((req, res) => {
  let url;
  try {
    url = new URL(req.url);
  } catch {
    res.writeHead(400).end();
    return;
  }
  if (url.host !== HOST) {
    res.writeHead(502, { connection: 'close' }).end();
    return;
  }
  req.resume();
  const part = url.searchParams.get('p') ?? '';
  if (url.pathname === '/ev') {
    events.push({ part, e: url.searchParams.get('e'), size: url.searchParams.get('s') });
    res.writeHead(204).end();
    return;
  }
  if (url.pathname === '/favicon.ico') {
    res.writeHead(404).end();
    return;
  }
  const record = { path: url.pathname + url.search, at: Date.now(), closedAt: null, bytes: 0 };
  asked.push(record);
  res.on('close', () => (record.closedAt = Date.now()));
  const page = (body) => {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
    res.end(body);
  };
  if (url.pathname === '/plain') page(html(`plain ${part}`, `<h1>plain ${part}</h1>${script(`next-${part}`)}`));
  else if (url.pathname === '/dwell') page(html('dwell', `<h1>A page to stay on</h1><p>Some words.</p>${script(part)}`));
  else if (url.pathname === '/image') page(html('image', `<h1>A page with a picture that never comes</h1>${script(part)}<img src="/held?p=${part}-img" alt="">`));
  else if (url.pathname === '/tall') page(html('tall', `${script(part)}${tall()}`));
  else if (url.pathname === '/long') page(html('long', `${script(part)}${long()}`));
  else if (url.pathname === '/held') return; // never answered
  else if (url.pathname === '/file') {
    const head = { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="data.bin"' };
    if (url.searchParams.has('whole')) {
      res.writeHead(200, { ...head, 'content-length': '4096' });
      res.end('a'.repeat(4096));
      return;
    }
    res.writeHead(200, head);
    const chunk = Buffer.alloc(8192, 'a');
    const timer = setInterval(() => {
      res.write(chunk);
      record.bytes += chunk.length;
    }, 200);
    res.on('close', () => clearInterval(timer));
  } else res.writeHead(404).end();
});
site.on('connect', (_req, socket) => {
  socket.on('error', () => {});
  socket.end('HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n');
});
site.on('clientError', (_error, socket) => socket.destroy());

// ---- the sidecar's API ----------------------------------------------------
/** A call on a connection of its own, which `drop` cuts. */
function call(method, route, body) {
  let request;
  const promise = new Promise((resolve) => {
    const data = body === undefined ? undefined : JSON.stringify(body);
    const headers = { 'x-kage-sidecar-token': TOKEN };
    if (data !== undefined) {
      headers['content-type'] = 'application/json';
      headers['content-length'] = Buffer.byteLength(data);
    }
    request = http.request({ host: '127.0.0.1', port: PORT, method, path: route, headers, agent: false }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let parsed = text;
        try {
          parsed = JSON.parse(text);
        } catch {}
        resolve({ status: res.statusCode, body: parsed });
      });
      res.on('error', (error) => resolve({ status: 0, error: error.message }));
    });
    request.on('error', (error) => resolve({ status: 0, error: error.message }));
    request.setTimeout(150_000, () => request.destroy(new Error('no answer within 150 s')));
    request.end(data);
  });
  return { promise, drop: () => request.destroy() };
}

function files(directory) {
  let entries;
  try {
    entries = fs.readdirSync(directory, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries.flatMap((entry) => {
    const file = path.join(directory, entry.name);
    if (entry.isDirectory()) return files(file);
    try {
      return [{ name: file, size: fs.statSync(file).size }];
    } catch {
      return [];
    }
  });
}
const downloads = () => fs.readdirSync('/tmp').filter((name) => name.startsWith('kage-downloads-')).flatMap((name) => files(`/tmp/${name}`));
const listed = (list) => (list.length === 0 ? 'none' : list.map((f) => `${path.basename(f.name)} (${f.size} bytes)`).join(', '));

const request = (url, extra = {}, capture = {}) => ({
  url,
  wait: { until: 'load' },
  capture: { dom: true, raw: false, xhr: null, console: false, screenshot: null, pdf: null, ...capture },
  timeout_ms: 40_000,
  ...extra,
});
const SHOT = { screenshot: { full_page: true, format: 'png' } };
const PDF = { pdf: {} };

let context;
let size;
const left = []; // artifact files that dropped calls left behind
const navigate = (body) => call('POST', `/v1/contexts/${context}/navigate`, body);

/** The next plain page, asked for again for as long as the context is busy. */
async function next(part, since) {
  let refusals = 0;
  for (;;) {
    const sent = Date.now();
    const answer = await navigate(request(`${SITE}/plain?p=${part}`)).promise;
    const busy = answer.status === 409 && answer.body?.code === 'context_busy';
    if (!busy || Date.now() - since > 120_000) return { answer, sent, refusals };
    refusals += 1;
    await sleep(250);
  }
}

function pageIsRight(what, part, answer) {
  const url = `${SITE}/plain?p=${part}`;
  const body = answer.body ?? {};
  const ok =
    answer.status === 200 && body.error === null && body.status === 200 && body.final_url === url &&
    body.title === `plain ${part}` && String(body.dom_html).includes(`<h1>plain ${part}</h1>`);
  return check(what, ok, `200, error null, status 200, "plain ${part}" at its own address`,
    `${answer.status}, error ${JSON.stringify(body.error ?? body.code ?? null)}, status ${body.status}, title ${JSON.stringify(body.title ?? null)}, final_url ${body.final_url}`,
    brief(answer));
}

/**
 * One navigate, cut once `middle()` says the moment is there, then a plain one.
 * `bound` is the longest the context may stay busy, in seconds; `held` a path
 * whose connection the browser must let go of.
 */
async function cut({ name, part, path: asks, body, middle, moment, bound, held, within }) {
  const before = new Set(files(ARTIFACTS).map((f) => f.name));
  const began = Date.now();
  const running = navigate(body);
  let answered = null;
  running.promise.then((answer) => (answered = answer));
  const until = Date.now() + 40_000;
  let met = false;
  while (answered === null && Date.now() < until) {
    if (middle(before)) {
      met = true;
      break;
    }
    await sleep(10);
  }
  if (!met || answered !== null) {
    notMet(`${name}: the cut was to come ${moment}; ${answered === null ? 'that was not seen in 40 s' : 'the call had answered first'}`);
    detail(`answer: ${answered === null ? 'none' : brief(answered)}\nasked: ${JSON.stringify(asked.slice(-4))}\n/tmp: ${fs.readdirSync('/tmp').join(' ')}\ndownloads: ${listed(downloads())}`);
    running.drop();
    await next(`${part}-after`, Date.now());
    return;
  }
  running.drop();
  const dropped = Date.now();
  note(`${name}: cut ${dropped - began} ms after the call, ${moment}, no answer yet`);
  const { answer, sent, refusals } = await next(part, dropped);
  const busy = (sent - dropped) / 1000;
  note(`${name}: ${refusals} refusals context_busy; the next navigate was taken ${busy.toFixed(1)} s after the cut`);
  check(`${name}: context_busy ends`, busy <= bound && answer.status !== 409, `within ${bound} s of the cut`, `${busy.toFixed(1)} s`, brief(answer));
  pageIsRight(`${name}: the next page`, part, answer);
  await sleep(1500);
  const shown = events.find((x) => x.part === `next-${part}` && x.e === 'loaded')?.size;
  check(`${name}: the window of the next page`, shown === size, size, shown);
  const pings = count(part, 'ping');
  await sleep(4000);
  if (pings > 0) check(`${name}: no tab of the cut page stays`, count(part, 'ping') === pings, 'no further ping of its script in 4 s', `${count(part, 'ping') - pings} more`);
  check(`${name}: the site was asked for the cut page`, askedFor(asks).length === 1, 'once', `${askedFor(asks).length} times`);
  if (held !== undefined) {
    const record = askedFor(held)[0];
    const after = record?.closedAt == null ? null : (record.closedAt - sent) / 1000;
    check(`${name}: the browser let the held connection go`, after !== null && after <= within,
      `closed at the latest ${within} s after the next navigate was sent`, after === null ? 'still open' : `${after.toFixed(1)} s after it (negative: before)`);
  }
  const saved = downloads();
  check(`${name}: nothing in a download folder`, saved.length === 0, 'no file', listed(saved));
  const orphans = files(ARTIFACTS).filter((f) => !before.has(f.name));
  left.push(...orphans.map((f) => f.name));
  check(`${name}: no artifact of the dropped call stays`, orphans.length === 0, 'no new file below the artifacts directory', listed(orphans));
}

async function main() {
  await new Promise((resolve) => site.listen(3128, '127.0.0.1', resolve));
  const generated = await call('POST', '/v1/personas/generate', {
    seed: randomBytes(32).toString('hex'),
    claimed_os: ENGINE === 'chromium' ? 'linux' : 'windows',
    languages: ['en-GB', 'en'],
    generator: ENGINE === 'chromium' ? null : 'camoufox-js',
  }).promise;
  if (!check('a persona is generated', generated.status === 200, 200, generated.status, brief(generated))) return;
  const persona = randomUUID();
  const open = {
    persona_id: persona,
    fingerprint: generated.body.fingerprint,
    proxy: { server: 'http://127.0.0.1:3128', username: 'try', password: randomUUID() },
    locale: 'en-GB',
    languages: ['en-GB', 'en'],
    timezone: 'Europe/London',
    geolocation: null,
    screen: generated.body.summary.screen,
    profile_dir: `personas/${persona}`,
  };
  const opened = await call('POST', '/v1/contexts', open).promise;
  if (!check('a context opens', opened.status === 201, 201, opened.status, brief(opened))) return;
  context = opened.body.context_id;

  // The ordinary case of each kind of call, so that a broken bench is no find.
  const plain = await navigate(request(`${SITE}/plain?p=base`)).promise;
  if (!pageIsRight('ordinary: a plain navigate', 'base', plain)) return;
  await sleep(1500);
  size = events.find((x) => x.part === 'next-base' && x.e === 'loaded')?.size;
  if (!check('ordinary: the page told the site it was loaded', size !== undefined, 'its beacon', size)) return;
  for (const [what, url, extra, capture, ok] of [
    ['a full-page screenshot', `${SITE}/tall?p=base-shot`, {}, SHOT, (b) => b.screenshot !== null],
    ['a PDF', `${SITE}/long?p=base-pdf`, {}, PDF, (b) => b.pdf !== null],
    ['a file that comes whole', `${SITE}/file?whole=1`, {}, { raw: true }, (b) => b.download !== null && b.raw_body?.data?.length === 4096],
  ]) {
    const began = Date.now();
    const answer = await navigate(request(url, extra, capture)).promise;
    const good = answer.status === 200 && ok(answer.body);
    check(`ordinary: ${what}`, good, 'it in the result', good ? `it, after ${Date.now() - began} ms` : `${answer.status}`, brief(answer));
  }
  // As Kage does with what it takes: what is there now is no dropped call's.
  for (const file of files(ARTIFACTS)) fs.rmSync(file.name, { force: true });

  await cut({
    name: 'load, no document yet', part: 'load', path: '/held?p=load', held: '/held?p=load', within: 2,
    body: request(`${SITE}/held?p=load`, { timeout_ms: 15_000 }),
    middle: () => askedFor('/held?p=load').length >= 1,
    moment: 'while the site held the document', bound: 25,
  });
  await cut({
    name: 'load, a picture still coming', part: 'image', path: '/image?p=image', held: '/held?p=image-img', within: 8,
    body: request(`${SITE}/image?p=image`, { timeout_ms: 15_000 }),
    middle: () => askedFor('/held?p=image-img').length >= 1 && count('image', 'ping') >= 1,
    moment: 'with the document shown and its load event held by a picture', bound: 30,
  });
  await cut({
    name: 'dwell', part: 'dwell', path: '/dwell?p=dwell',
    body: request(`${SITE}/dwell?p=dwell`, { dwell_ms: 20_000, behavior: { dwell: 'fixed', wander: true } }),
    middle: () => count('dwell', 'loaded') >= 1 && count('dwell', 'ping') >= 4,
    moment: 'in a dwell of 20 s, the page loaded and pinging', bound: 30,
  });
  const newFile = (before, ending) => files(ARTIFACTS).some((f) => !before.has(f.name) && f.name.includes(ending));
  await cut({
    name: 'full-page screenshot', part: 'shot', path: '/tall?p=shot',
    body: request(`${SITE}/tall?p=shot`, {}, SHOT),
    // Chrome fires `resize` as it takes the picture; Firefox shows a page nothing.
    middle: (before) => count('shot', 'loaded') >= 1 && (ENGINE === 'firefox' || count('shot', 'resize') >= 1) && !newFile(before, 'screenshot'),
    moment: ENGINE === 'firefox' ? 'after the load, before the picture was written' : 'at the resize of the picture, before it was written', bound: 40,
  });
  await cut({
    name: 'PDF', part: 'pdf', path: '/long?p=pdf',
    body: request(`${SITE}/long?p=pdf`, {}, PDF),
    middle: (before) => count('pdf', 'beforeprint') >= 1 && !newFile(before, '.pdf'),
    moment: 'at beforeprint, before the PDF was written', bound: 40,
  });
  const endless = () => askedFor('/file?p=file')[0];
  await cut({
    name: 'a file being saved', part: 'file', path: '/file?p=file', held: '/file?p=file', within: 2,
    body: request(`${SITE}/file?p=file`, { timeout_ms: 60_000, max_body_bytes: 50_000_000 }, { raw: true }),
    middle: () => (endless()?.bytes ?? 0) >= 65_536 && downloads().length >= 1,
    moment: 'with a part of the file in the download folder and more coming', bound: 10,
  });

  const again = await call('POST', '/v1/contexts', open).promise;
  check('the same open answers with the open context', again.status === 201 && again.body.reused === true && again.body.context_id === context,
    '201, reused true, the same id', `${again.status}, reused ${again.body?.reused}`, brief(again));
  const health = await call('GET', '/v1/health').promise;
  check('health', health.status === 200 && health.body.contexts_in_use === 1, '200 with 1 context', `${health.status} with ${health.body?.contexts_in_use}`, brief(health));
  const closed = await call('DELETE', `/v1/contexts/${context}`).promise;
  check('the context closes', closed.status === 204, 204, closed.status, brief(closed));
  note(`after the close, ${left.filter((f) => fs.existsSync(f)).length} of ${left.length} artifact files of dropped calls are still there`);
}

try {
  await main();
  say('END');
} catch (error) {
  say(`FAIL ${ENGINE}: the client itself failed`);
  detail(error?.stack ?? error);
}
process.exit(0);
JS
chmod a+r "${OUT}/client.mjs"

docker network create --internal qa3-060 > /dev/null || { _bench "no network"; exit 3; }
SIDECAR_TOKEN="$(od --address-radix=n --read-bytes=32 --format=x1 /dev/urandom | tr -d ' \n')"
export SIDECAR_TOKEN

sidecar_up() { docker exec "qa3-060-$1" node dist/healthcheck.js; }

for engine in chromium firefox; do
    echo "==> ${engine}"
    name="qa3-060-${engine}"
    own=(--pids-limit 1024)
    if [ "${engine}" = chromium ]; then own=(--pids-limit 4096 --security-opt "seccomp=${QA_REPO}/deploy/seccomp/chromium.json"); fi
    docker run --detach --label qa3 --name "${name}" --network qa3-060 \
        --read-only --cap-drop ALL --security-opt no-new-privileges:true "${own[@]}" \
        --init --shm-size 1g --tmpfs /tmp --memory 4g --cpus 2 \
        --volume /var/lib/kage/personas --volume /var/lib/kage/artifacts/sidecar \
        --volume "$(realpath "${OUT}/client.mjs"):/try/client.mjs:ro" \
        --env SIDECAR_TOKEN --env SIDECAR_CONTEXT_IDLE_MS=360000 --env SIDECAR_AUDIO=pulse \
        "kage-browser-${engine}:dev" > /dev/null || { _bench "the ${engine} sidecar did not start"; exit 3; }
    until_true 90 "the ${engine} sidecar answers its health check" sidecar_up "${engine}"
    if [ "${HELD}" != true ]; then
        docker logs --tail 40 "${name}" 2>&1
        docker rm --force --volumes "${name}" > /dev/null
        continue
    fi
    ended=0 failed_before="${_failed}" unmet_before="${_unmet}"
    while IFS= read -r line; do
        case "${line}" in
        "PASS "*) pass "${line#PASS }" ;;
        "FAIL "*) fail "${line#FAIL }" ;;
        "NOTMET "*) not_met "${line#NOTMET }" ;;
        END) ended=1 ;;
        *) echo "${line}" ;;
        esac
    done < <(timeout 600 docker exec "${name}" node /try/client.mjs 2>&1)
    equal "${engine}: the client ran to its end" "${ended}" 1
    equal "${engine}: the sidecar still runs" "$(docker inspect --format '{{.State.Running}}' "${name}")" true
    if [ "${_failed}" -gt "${failed_before}" ] || [ "${_unmet}" -gt "${unmet_before}" ]; then
        echo "     last lines of the ${engine} sidecar:"
        docker logs --tail 60 "${name}" 2>&1 | cut -c 1-600
    fi
    # Its log is kept by the runner only while the container is there.
    docker logs "${name}" > "${OUT}/sidecar-${engine}.log" 2>&1
    docker rm --force --volumes "${name}" > /dev/null
done
finish
