// Never merged. Writes down what full-page pictures of large pages hold and
// what the page notices of them, for the run before and after F578.
import { readFileSync, writeFileSync } from 'node:fs';

const once = (file, at, put) => {
  const text = readFileSync(file, 'utf8');
  if (text.split(at).length !== 2) throw new Error(`${file}: ${at}`);
  writeFileSync(file, text.replace(at, () => put + at));
};
once('tests/fixtures/site/server.mjs', '  // A document of more characters than one read brings back.\n', `
  '/zz/size': (_req, res, url) => {
    const [width, height] = ['width', 'height'].map((side) => Number(url.searchParams.get(side)));
    const bands = Array.from({ length: Math.ceil(height / 200) }, (_, at) => {
      const colour = [at, at / 6, at / 36].map((part) => 40 * (Math.floor(part) % 6));
      return \`<div style="width: \${width || '100%'}\${width ? 'px' : ''}; height: \${Math.min(200, height - at * 200)}px; background: rgb(\${colour.join()})"></div>\`;
    });
    html(res, page('Size', \`<style>body { margin: 0 } #log { position: absolute; top: 0; left: 0; display: none }</style>\${bands.join('')}<pre id="log"></pre><script>
      const log = [];
      const note = (what) => { log.push([what, innerWidth, innerHeight, outerWidth, outerHeight, visualViewport.width, visualViewport.height, scrollX, scrollY, document.documentElement.clientHeight]); document.getElementById('log').textContent = JSON.stringify(log); };
      note('start');
      for (const what of ['resize', 'scroll', 'focus', 'blur']) addEventListener(what, () => note(what));
      visualViewport.addEventListener('resize', () => note('visual'));
      document.addEventListener('visibilitychange', () => note(document.visibilityState));
      new ResizeObserver(() => note('observed')).observe(document.documentElement);
    </script>\`));
  },
`);
once('sidecar/packages/engine-core/src/testing/parity.ts', "    it('shows in every row of a full-page picture the row of the page", `
    everyIt('zz-pictures', async () => {
      const out: Record<string, unknown> = {};
      const band = (y: number) => String([1, 6, 36].map((part) => 40 * (Math.floor(Math.floor(y / 200) / part) % 6)));
      await withContext('zz-pictures', async (context) => {
        for (const [width, height, format] of [
          [0, 16_000, 'png'], [0, 16_383, 'webp'], [0, 16_384, 'png'], [0, 16_384, 'webp'], [0, 16_385, 'png'], [0, 40_000, 'png'], [0, 40_000, 'jpeg'], [0, 40_000, 'webp'],
          [16_384, 1000, 'png'], [20_000, 1000, 'png'], [5000, 9000, 'png'], [5000, 12_000, 'png'], [16_000, 9000, 'png'],
        ] as const) {
          const what = [width, height, format].join(' ');
          const began = Date.now();
          const run = await flow(context, { timeout_ms: 60_000, capture: { ...NO_CAPTURE, dom: true }, actions: [
            { action: 'goto', url: named('/zz/size?width=' + width + '&height=' + height) },
            { action: 'wait_for', ms: 300 },
            { action: 'screenshot', options: { full_page: true, format } },
            { action: 'wait_for', ms: 500 },
          ] });
          const shot = run.steps[2]?.capture ?? null;
          const image = shot?.screenshot == null ? null : await readFile(path.join(root, 'artifacts', shot.screenshot.path));
          const pixels = image !== null && format === 'png' ? firstPixels(image) : null;
          const log = /<pre id="log">([^<]*)/.exec(run.final.result.dom_html ?? '')?.[1] ?? 'null';
          out[what] = {
            ok: run.steps.map((step) => step.error), size: image === null ? null : [image.subarray(1, 4).toString('latin1') === 'PNG' ? image.readUInt32BE(16) : null, heightOf(image)], bytes_known: image !== null && image.length > 0,
            first_wrong: pixels?.findIndex((pixel, y) => String(pixel) !== band(y)) ?? null, there: pixels?.find((pixel, y) => String(pixel) !== band(y)) ?? null,
            notes: shot?.capture_notes ?? null, noticed: JSON.parse(log),
          };
          console.log('took', what, Date.now() - began);
        }
      });
      // PDFs the browser shows (F609): whole, slow, of a site that gives parts, larger, and as the answer of a flow's step.
      await withContext('zz-pdfs', async (context) => {
        for (const at of ['', '?pauses=2500', '?parts', '?kb=300&parts', '?kb=3000&parts', '?kb=3000&parts&pauses=3000', '?kb=3000', '?kb=9000', '?kb=17000']) {
          const file = Buffer.from(await (await fetch('http://127.0.0.1:' + String(site.port) + '/shown.pdf' + at)).arrayBuffer());
          await site.reset();
          const began = Date.now();
          const r = await go(context, named('/shown.pdf' + at), { capture: { ...NO_CAPTURE, raw: true }, max_body_bytes: 30_000_000, timeout_ms: 20_000 });
          const body = r.raw_body === null ? null : Buffer.from(r.raw_body.data, r.raw_body.encoding === 'base64' ? 'base64' : 'utf8');
          console.log('took pdf', at, Date.now() - began);
          out['pdf ' + at] = { status: r.status, error: r.error, missing: r.missing, sent: file.length, bytes: body?.length ?? null, as_sent: body?.equals(file) ?? null, asked: (await site.requests()).map((q) => [q.path, q.headers.filter(([name]) => !/^(host|referer)$/i.test(name)).map(String)]) };
        }
      });
      appendFileSync(process.env['KAGE_PICTURES_OUT']!, JSON.stringify(out, null, 1));
    }, 600_000);

`);
