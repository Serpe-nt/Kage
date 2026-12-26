// @ts-nocheck
/* eslint-disable */
/** Never merged: what each browser tells of a request whose answer a page does not read (F543). */
import { mkdtempSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import path from 'node:path';

import { it } from 'vitest';

import { ArtifactWriter } from '../artifacts.js';
import { silentLog } from '../engine.js';
import { startTestProxy } from './test-proxy.js';

const CASES = [];
for (const method of ['GET', 'POST'])
  for (const store of ['', 'nostore'])
    for (const body of ['chunked', 'length', 'large', '204'])
      for (const read of ['', 'read']) CASES.push([method, store, body, read]);
CASES.push(['GET', '', 'late', ''], ['GET', '', 'late', 'read'], ['GET', 'nostore', 'late', ''], ['GET', 'nostore', 'late', 'read'], ['GET', 'nostore', 'pieces', 'read'], ['GET', 'nostore', 'pieces', ''], ['GET', '', 'pieces', 'read'], ['GET', '', 'drips', 'read'], ['GET', '', 'hang', '']);

export function measureIdle(name, createEngine) {
  it('idle', { timeout: 1_500_000 }, async () => {
    const server = http.createServer((req, res) => {
      const url = new URL(req.url, 'http://idle.kage.test');
      if (url.pathname === '/favicon.ico') return; // never answered
      if (url.pathname === '/page') {
        res.writeHead(200, { 'content-type': 'text/html' });
        const [method, store, body, read] = JSON.parse(url.searchParams.get('of'));
        res.end(`<!doctype html><title>Idle</title><script>
addEventListener('load', () => {
  const asked = fetch('/answer?store=${store}&body=${body}', { method: '${method}' ${method === 'POST' ? ", body: 'x'" : ''} });
  ${read ? 'asked.then((answer) => answer.text()).catch(() => undefined);' : 'asked.catch(() => undefined);'}
});</script>`);
        return;
      }
      const headers = { 'content-type': 'text/plain', ...(url.searchParams.get('store') ? { 'cache-control': 'no-store' } : {}) };
      const body = url.searchParams.get('body');
      if (body === '204') {
        res.writeHead(204, headers);
        res.end();
      } else if (body === 'length') {
        res.writeHead(200, { ...headers, 'content-length': '2' });
        res.end('ok');
      } else if (body === 'large') {
        res.writeHead(200, { ...headers, 'content-length': '3000000' });
        res.end('x'.repeat(3_000_000));
      } else if (body === 'late') {
        res.writeHead(200, headers);
        res.write('a');
        setTimeout(() => res.end('b'), 3000);
      } else if (body === 'pieces') {
        res.writeHead(200, headers);
        for (let nth = 0; nth < 7; nth += 1) setTimeout(() => (nth === 6 ? res.end('z') : res.write('y')), nth * 1000);
      } else if (body === 'drips') {
        res.writeHead(200, headers);
        const drip = setInterval(() => res.write('.'), 200);
        res.on('close', () => clearInterval(drip));
      } else if (body !== 'hang') {
        res.writeHead(200, headers);
        res.end('ok');
      }
    });
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const proxy = await startTestProxy({ httpPort: server.address().port });
    const root = mkdtempSync(path.join(tmpdir(), `idle-${name}-`));
    const engine = await createEngine({ personasDir: path.join(root, 'personas'), gl: 'llvmpipe', selftestPages: [], log: silentLog });
    const env = { artifacts: new ArtifactWriter(path.join(root, 'artifacts')), defaultArtifactPrefix: 'idle', selftestPages: [] };
    const languages = ['de-DE', 'de', 'en-US', 'en'];
    const { fingerprint } = await engine.generatePersona({
      seed: '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac',
      claimed_os: name === 'firefox' ? 'windows' : 'linux',
      languages,
      generator: name === 'firefox' ? 'camoufox-js' : null,
      screen: { min_width: 1600, max_width: 1920, min_height: 900, max_height: 1080 },
    });
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint,
      proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
      locale: 'de-DE',
      languages,
      timezone: 'Europe/Berlin',
      geolocation: { latitude: 52.52, longitude: 13.405, accuracy_m: 35 },
      screen: fingerprint.native.screen,
      profile_dir: 'idle',
    });
    let began = Date.now();
    let told = [];
    const { context: driven } = context.parts;
    for (const event of ['request', 'response', 'requestfinished', 'requestfailed'])
      driven.on(event, (one) => {
        const asked = event === 'response' ? one.request() : one;
        const at = new URL(asked.url()).pathname;
        if (at !== '/page') told.push(`${event}${at === '/answer' ? '' : at}@${Date.now() - began}`);
      });
    const raws = new Map();
    let raw = [];
    const side = driven._connection.toImpl(driven)._browser._connection._transport;
    const handOn = side.onmessage;
    side.onmessage = (message) => {
      const { requestId, request, url } = message.params ?? {};
      if (/^Network\.requestWillBeSent$/.test(message.method ?? '')) raws.set(requestId, request?.url ?? url ?? '');
      if (/^Network/.test(message.method ?? '') && raws.get(requestId)?.includes('/answer')) raw.push(`${message.method.slice(8)}@${Date.now() - began}`);
      handOn(message);
    };
    for (const one of CASES) {
      told = [];
      raw = [];
      began = Date.now();
      const result = await context.navigate(
        {
          url: `http://idle.kage.test/page?of=${encodeURIComponent(JSON.stringify(one))}`,
          wait: { until: 'load', extra_ms: 8000 },
          timeout_ms: 30_000,
          capture: { dom: false, raw: false, xhr: null, console: false, screenshot: null, pdf: null },
        },
        env,
      );
      console.log(`IDLE ${name} ${one.join('/')} error=${result.error?.code ?? 'none'} | driver: ${told.join(' ')} | raw: ${raw.slice(0, 12).join(' ')}`);
    }
    await context.close();
    await proxy.stop();
    server.closeAllConnections();
    server.close();
  });
}
