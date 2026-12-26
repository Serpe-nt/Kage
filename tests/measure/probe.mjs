// Never merged. Adds pages and a test that write down what is read of a page,
// and what a page and the site notice, for the run with and without F565.
import { readFileSync, writeFileSync } from 'node:fs';

const once = (file, at, put) => {
  const text = readFileSync(file, 'utf8');
  if (text.split(at).length !== 2) throw new Error(`${file}: ${at}`);
  writeFileSync(file, text.replace(at, () => put + at));
};
const seen = `<script>addEventListener('load', () => setTimeout(() => {
  const [n] = performance.getEntriesByType('navigation');
  const out = document.createElement('pre'); out.id = 'seen';
  out.textContent = JSON.stringify({ transfer: n.transferSize, encoded: n.encodedBodySize, decoded: n.decodedBodySize, protocol: n.nextHopProtocol, type: n.type, delivery: n.deliveryType, status: n.responseStatus, worker: n.workerStart > 0, charset: document.characterSet, resources: performance.getEntriesByType('resource').length });
  document.body.append(out);
}, 50));</script>`;
once('tests/fixtures/site/server.mjs', "  // One a browser keeps and asks for again (F178).\n", `
  '/zz/plain': (_req, res) => send(res, 200, 'text/html; charset=koi8-r', inBytes(PRIVET_KOI8, ${JSON.stringify(seen)}), { 'cache-control': 'max-age=600' }),
  '/zz/from': (_req, res) => html(res, page('From', '<a class="next" href="/zz/plain">on</a>')),
  '/zz/heavy': (_req, res) => {
    res.writeHead(200, { 'content-type': 'text/html; charset=koi8-r' });
    const body = inBytes(PRIVET_KOI8, ${JSON.stringify(seen)});
    const head = body.subarray(0, body.length - 14);
    res.write(head);
    res.write('<p>' + Array.from({ length: 8 }, (_, i) => '<img src="/zz/blob?' + i + '">').join('') + '</p>' + ' '.repeat(2000));
    setTimeout(() => res.end('</body></html>'), 4000);
  },
  '/zz/blob': (_req, res) => send(res, 200, 'image/png', Buffer.alloc(4_000_000, 7), { 'cache-control': 'no-store' }),
  // Of ordinary size, just asked for as sent, and too large for that: what fills them is no text a page shows.
  '/zz/of/4': (_req, res) => send(res, 200, 'text/html; charset=koi8-r', Buffer.concat([inBytes(PRIVET_KOI8), Buffer.from(('<!--' + 'x'.repeat(93) + '-->').repeat(40_000))])),
  '/zz/of/7': (_req, res) => send(res, 200, 'text/html; charset=koi8-r', Buffer.concat([inBytes(PRIVET_KOI8), Buffer.from(('<!--' + 'x'.repeat(93) + '-->').repeat(78_000))])),
  '/zz/of/9': (_req, res) => send(res, 200, 'text/html; charset=koi8-r', Buffer.concat([inBytes(PRIVET_KOI8), Buffer.from(('<!--' + 'x'.repeat(93) + '-->').repeat(90_000))])),
  '/zz/script': (_req, res) => send(res, 200, 'text/html; charset=utf-8', '<!doctype html><title>s</title><body><script>fetch("/zz/latin1").then((r) => r.text()).then(() => { document.body.dataset.done = "1"; });</script>'),
  '/zz/latin1': (_req, res) => send(res, 200, 'application/json; charset=iso-8859-1', Buffer.from('{"a":"ä"}', 'latin1')),
  '/zz/sw/start': (_req, res) => html(res, '<!doctype html><title>start</title><body><script>navigator.serviceWorker.register("/zz/sw/worker.js").then(() => navigator.serviceWorker.ready).then(() => { document.body.dataset.done = "1"; });</script>'),
  '/zz/sw/worker.js': (_req, res) => send(res, 200, 'text/javascript', 'addEventListener("install", () => skipWaiting()); addEventListener("activate", (e) => e.waitUntil(clients.claim())); addEventListener("fetch", (e) => { if (e.request.url.endsWith("/zz/sw/page")) e.respondWith(new Response(new Uint8Array([0x3c,0x74,0x69,0x74,0x6c,0x65,0x3e,0xf0,0xd2,0xc9,0xd7,0xc5,0xd4]), { headers: { "content-type": "text/html; charset=koi8-r" } })); });'),
`);
once('sidecar/packages/engine-core/src/testing/parity.ts', "    it('gives the raw body as the site sent it, in every encoding (F565, F566)'", `
    everyIt('zz-bodies', async () => {
      const out: Record<string, unknown> = {};
      const ALL: CaptureOptions = { ...NO_CAPTURE, dom: true, raw: true, xhr: { content_types: ['*/*'], max_bytes: 1_000_000 } };
      const said = (r: PageResult) => /<pre id="seen">([^<]*)/.exec(r.dom_html ?? '')?.[1] ?? null;
      const raw = (r: PageResult) => r.raw_body === null ? null : { bytes: r.raw_body.bytes, encoding: r.raw_body.encoding, starts: Buffer.from(r.raw_body.data.slice(0, 400), r.raw_body.encoding === 'base64' ? 'base64' : 'utf8').toString('hex').replace(/(.{400}).*/, '$1') };
      await withContext('zz-bodies', async (context) => {
        await site.reset();
        const keep = async (what: string, url: string, change: Partial<NavigateRequest> = {}) => {
          const began = Date.now();
          const r = await go(context, url, { capture: ALL, ...change });
          out[what] = { raw: raw(r), seen: said(r), title: r.title, error: r.error, missing: r.missing, xhr: r.xhr.map((x) => [x.url.replace(/^.*\\/zz/, '/zz'), x.body]), ms: Date.now() - began };
        };
        const wait = { until: 'load', selector: '#seen' } as const;
        await keep('plain', named('/zz/plain'), { wait });
        await keep('again from the cache', named('/zz/plain'), { wait });
        await keep('heavy', named('/zz/heavy'), { wait });
        for (const size of ['plain', 'of/4', 'of/7', 'of/9']) {
          const direct = Buffer.from(await (await fetch('http://127.0.0.1:' + String(site.port) + '/zz/' + size)).arrayBuffer());
          const took: number[] = [];
          let last: PageResult | null = null;
          for (let round = 0; round < 7; round += 1) {
            const began = Date.now();
            last = await go(context, named('/zz/' + size), { capture: { ...NO_CAPTURE, raw: true } });
            took.push(Date.now() - began);
          }
          const body = last?.raw_body ?? null;
          const bytes = body === null ? null : Buffer.from(body.data, body.encoding === 'base64' ? 'base64' : 'utf8');
          out['size ' + size] = { error: last?.error ?? null, missing: last?.missing, sent: direct.byteLength, bytes: bytes?.byteLength, as_sent: bytes?.equals(direct), starts: bytes?.subarray(0, 3).toString('hex') };
          console.log('took', size, JSON.stringify(took));
        }
        await keep('a script', named('/zz/script'), { wait: { until: 'load', selector: 'body[data-done]' } });
        await keep('worker start', secure('/zz/sw/start'), { wait: { until: 'load', selector: 'body[data-done]' } });
        await keep('from a worker', secure('/zz/sw/page'));
        const run = await flow(context, { timeout_ms: 60_000, capture: ALL, actions: [
          { action: 'goto', url: named('/zz/from') }, { action: 'click', selector: 'a.next' }, { action: 'wait_for', selector: '#seen' }, { action: 'extract', capture: ALL }, { action: 'back' } ] });
        out['clicked in a flow'] = { raw: raw(run.steps[3]?.capture as PageResult), seen: said(run.steps[3]?.capture as PageResult) };
        out['gone back'] = { raw: raw(run.final.result) };
        out['asked'] = (await site.requests()).filter((r) => r.path.startsWith('/zz/') && !r.path.startsWith('/zz/blob')).map((r) => [r.path, r.headers]);
      });
      appendFileSync(process.env['KAGE_BODIES_OUT']!, JSON.stringify(out, null, 1));
    }, 300_000);

`);
