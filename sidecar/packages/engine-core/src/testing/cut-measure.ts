// @ts-nocheck
/* eslint-disable */
/** Never merged: what each engine makes of a page whose connection ends half way (F516). */
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync } from 'node:fs';
import http2 from 'node:http2';
import net, { type AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import tls from 'node:tls';
import { gzipSync } from 'node:zlib';

import type { NavigateRequest, OpenContextRequest } from '@kage/contract';
import { it } from 'vitest';

import { ArtifactWriter } from '../artifacts.js';
import { silentLog, type Engine, type EngineOptions } from '../engine.js';
import type { FingerprintDocument } from '../fingerprint.js';
import { startTestProxy } from './test-proxy.js';

const CERTS = process.env['KAGE_CUT_CERTS'] ?? '';
const FIRST = '<!doctype html><title>Half</title><p id="first">first</p>'.padEnd(3000, ' ');
const REST = '<p id="rest">rest</p>'.padEnd(3000, ' ');
const BODY = FIRST + REST;
const PACKED = gzipSync(Buffer.from(BODY + Array.from({ length: 3000 }, (_, n) => String(n * 7919)).join(' ')));
const chunk = (text: string) => `${Buffer.byteLength(text).toString(16)}\r\n${text}\r\n`;
const head = (...lines: string[]) =>
  ['HTTP/1.1 200 OK', 'Content-Type: text/html; charset=utf-8', ...lines, '', ''].join('\r\n');

/** What is sent for each path; the connection then ends as `end` says. */
const ANSWERS: Readonly<Record<string, Buffer | string>> = {
  '/length': head('Content-Length: 6000') + FIRST,
  '/chunks': head('Transfer-Encoding: chunked') + chunk(FIRST),
  '/chunk-cut': head('Transfer-Encoding: chunked') + chunk(FIRST).slice(0, 2000),
  '/head-only': head('Content-Length: 6000'),
  '/chunks-none': head('Transfer-Encoding: chunked'),
  '/close': head('Connection: close') + FIRST,
  '/gzip-length': Buffer.concat([
    Buffer.from(head('Content-Encoding: gzip', `Content-Length: ${String(PACKED.length)}`)),
    PACKED.subarray(0, PACKED.length >> 1),
  ]),
  '/cacheable': head('Content-Length: 6000', 'ETag: "a"', 'Accept-Ranges: bytes', 'Cache-Control: max-age=600') + FIRST,
  // The connection ends inside the head.
  '/head-status': 'HTTP/1.1 200 O',
  '/head-name': 'HTTP/1.1 200 OK\r\nDate: Sat, 26 Dec 2026 00:00:00 GMT\r\nContent-Ty',
  '/head-value': 'HTTP/1.1 200 OK\r\nContent-Type: text/html; char',
  '/head-length': 'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 60',
  '/head-line': 'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n',
  // Whole heads with nothing after them.
  '/empty-close': head('Connection: close'),
  '/empty-length': head('Content-Length: 0'),
  '/empty-403': 'HTTP/1.1 403 Forbidden\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n',
  '/whole-length': head('Content-Length: 6000') + BODY,
  '/whole-chunks': head('Transfer-Encoding: chunked') + chunk(BODY) + '0\r\n\r\n',
  '/whole-gzip': Buffer.concat([
    Buffer.from(head('Content-Encoding: gzip', `Content-Length: ${String(PACKED.length)}`)),
    PACKED,
  ]),
  '/whole-cacheable': head('Content-Length: 6000', 'Cache-Control: max-age=600') + BODY,
};

const serve = (socket: net.Socket) => {
  socket.on('error', () => undefined);
  let asked = '';
  let answered = false;
  socket.on('data', (data) => {
    asked += data.toString('latin1');
    if (!asked.includes('\r\n\r\n') || answered) {
      return;
    }
    answered = true;
    const target = asked.split(' ')[1] ?? '/';
    const url = new URL(target, 'http://cut.kage.test');
    console.log(`   asked ${url.pathname} ${/^range:.*$/im.exec(asked)?.[0] ?? ''} ${/^if-.*$/im.exec(asked)?.[0] ?? ''}`);
    socket.write(ANSWERS[url.pathname] ?? 'HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n');
    setTimeout(() => {
      if (url.searchParams.get('end') === 'reset') {
        // Under TLS the raw socket is reset below it.
        const raw = (socket as unknown as { _parent?: net.Socket })._parent ?? socket;
        raw.resetAndDestroy();
      } else if (url.searchParams.get('end') === 'raw') {
        // A FIN with no goodbye of TLS before it: a program that was killed.
        ((socket as unknown as { _parent?: net.Socket })._parent ?? socket).destroy();
      } else {
        socket.end();
      }
    }, 300);
  });
};

const listening = (server: net.Server) =>
  new Promise<number>((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve((server.address() as AddressInfo).port);
    });
  });

export function measureCuts(
  name: 'chromium' | 'firefox',
  createEngine: (options: EngineOptions) => Promise<Engine>,
): void {
  it('cuts', { timeout: 1_500_000 }, async () => {
    const files = { key: readFileSync(`${CERTS}/leaf.key`), cert: readFileSync(`${CERTS}/leaf.pem`) };
    const plain = await listening(net.createServer(serve));
    const secure = await listening(
      tls.createServer({ ...files, ALPNProtocols: ['http/1.1'] }, serve),
    );
    const two = http2.createSecureServer(files);
    two.on('sessionError', () => undefined);
    two.on('stream', (stream, headers) => {
      stream.on('error', () => undefined);
      const url = new URL(headers[':path'] ?? '/', 'https://h2.kage.test');
      const whole = url.pathname.startsWith('/whole');
      stream.respond({
        ':status': 200,
        'content-type': 'text/html; charset=utf-8',
        ...(url.pathname.endsWith('length') ? { 'content-length': '6000' } : {}),
      });
      if (url.pathname.startsWith('/empty')) {
        stream.end();
        return;
      }
      if (whole) {
        stream.end(BODY);
        return;
      }
      stream.write(FIRST);
      setTimeout(() => {
        if (url.searchParams.get('end') === 'stream') {
          stream.end();
        } else if (url.searchParams.get('end') === 'reset-stream') {
          stream.close(http2.constants.NGHTTP2_INTERNAL_ERROR);
        } else {
          stream.session?.destroy();
        }
      }, 300);
    });
    const twoPort = await listening(two);
    const proxy = await startTestProxy({
      httpPort: 1,
      tunnels: { 'cut.kage.test:443': secure, 'h2.kage.test:443': twoPort },
    });
    // The proxy of the suite parses plain answers: this one only joins sockets.
    const joined = await listening(
      net.createServer((socket) => {
        socket.once('data', (first) => {
          const absolute = /^[A-Z]+ http:\/\//.test(first.toString('latin1'));
          const upstream = net.connect(absolute ? plain : Number(new URL(proxy.server).port), '127.0.0.1');
          upstream.on('error', () => socket.destroy());
          socket.on('error', () => upstream.destroy());
          upstream.on('close', (failed) => (failed ? socket.resetAndDestroy() : socket.end()));
          upstream.write(first);
          socket.pipe(upstream);
          upstream.pipe(socket);
        });
      }),
    );
    const root = mkdtempSync(path.join(tmpdir(), `cut-${name}-`));
    const engine = await createEngine({
      personasDir: path.join(root, 'personas'),
      gl: 'llvmpipe',
      selftestPages: [],
      log: silentLog,
    });
    const env = {
      artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
      defaultArtifactPrefix: 'cut',
      selftestPages: [],
    } as unknown as Parameters<Awaited<ReturnType<Engine['openContext']>>['navigate']>[1];
    const languages = ['de-DE', 'de', 'en-US', 'en'];
    const { fingerprint } = await engine.generatePersona({
      seed: '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac',
      claimed_os: name === 'firefox' ? 'windows' : 'linux',
      languages,
      generator: name === 'firefox' ? 'camoufox-js' : null,
      screen: { min_width: 1600, max_width: 1920, min_height: 900, max_height: 1080 },
    });
    const document = fingerprint as FingerprintDocument;
    const profile = path.join(root, 'personas', 'cut');
    const db = path.join(profile, ...(name === 'firefox' ? ['user-data'] : ['home', '.pki', 'nssdb']));
    mkdirSync(db, { recursive: true, mode: 0o700 });
    execFileSync('certutil', ['-d', `sql:${db}`, '-N', '--empty-password']);
    execFileSync('certutil', ['-d', `sql:${db}`, '-A', '-t', 'C,,', '-n', 'cut', '-i', `${CERTS}/ca.pem`]);
    const context = await engine.openContext({
      persona_id: '0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e',
      fingerprint: document,
      proxy: { server: `http://127.0.0.1:${String(joined)}`, username: proxy.username, password: proxy.password },
      locale: 'de-DE',
      languages,
      timezone: 'Europe/Berlin',
      geolocation: { latitude: 52.52, longitude: 13.405, accuracy_m: 35 },
      screen: document.native.screen,
      profile_dir: 'cut',
    } as OpenContextRequest);
    interface Asked {
      isNavigationRequest(): boolean;
      failure(): { errorText: string } | null;
      sizes(): Promise<{ responseBodySize: number }>;
    }
    const words: string[] = [];
    const asked = new Set<string>();
    const { context: driven } = (
      context as unknown as {
        parts: { context: { on(event: string, heard: (asked: Asked) => void): void } };
      }
    ).parts;
    driven.on('requestfailed', (asked) => {
      if (asked.isNavigationRequest()) {
        words.push(`failed ${asked.failure()?.errorText ?? '?'}`);
      }
    });
    driven.on('requestfinished', (asked) => {
      if (asked.isNavigationRequest()) {
        words.push('finished');
        asked.sizes().then(
          (sizes) => words.push(`body=${String(sizes.responseBodySize)}`),
          () => undefined,
        );
      }
    });
    if (name === 'firefox') {
      // What the browser itself says, before the fix may change it.
      const side = (driven as any)._connection.toImpl(driven)._browser._connection._transport;
      const handOn = side.onmessage;
      side.onmessage = (message: any) => {
        const { requestId, status, headers, fromCache, transferSize, encodedBodySize, protocolVersion, errorCode, cause } =
          message.params ?? {};
        if (message.method === 'Network.requestWillBeSent' && cause === 'TYPE_DOCUMENT') {
          asked.add(requestId);
        } else if (asked.has(requestId) && /^Network/.test(message.method)) {
          console.log(
            `   raw ${message.method} ${JSON.stringify({ status, fromCache, transferSize, encodedBodySize, protocolVersion, errorCode, headers: headers?.map((one: any) => `${one.name}: ${one.value}`) })}`,
          );
        }
        handOn(message);
      };
    }
    if (name === 'chromium') {
      const side = (driven as any)._connection.toImpl(driven)._browser._connection._transport;
      const handOn = side.onmessage;
      side.onmessage = (message: any) => {
        const { requestId, type, statusCode, headersText, response, dataLength, encodedDataLength, errorText } = message.params ?? {};
        if (message.method === 'Network.requestWillBeSent' && type === 'Document') {
          asked.add(requestId);
        } else if (asked.has(requestId) && /^Network.(responseReceived|dataReceived|loading)/.test(message.method)) {
          console.log(
            `   raw ${String(message.sessionId).slice(0, 4)} ${message.method} ${JSON.stringify({ statusCode, headersText, status: response?.status, soFar: response?.encodedDataLength, dataLength, encodedDataLength, errorText })}`,
          );
        }
        handOn(message);
      };
    }
    const visit = async (url: string) => {
      words.length = 0;
      const began = Date.now();
      const result = await context.navigate(
        {
          url,
          wait: { until: 'load' },
          timeout_ms: 15_000,
          capture: { dom: true, raw: true, xhr: null, console: false, screenshot: null, pdf: null },
        } as NavigateRequest,
        env,
      );
      const kept = `dom=${String(result.dom_html?.length ?? null)} raw=${String(result.raw_body?.data.length ?? null)}`;
      console.log(
        `CUT ${name} ${url} => ${result.error === null ? 'ok' : `${result.error.code}/${String(result.error.net_error)}`} status=${String(result.status)} ${kept} ${String(Date.now() - began)}ms | driver: ${words.join(', ')}`,
      );
    };
    for (const scheme of ['http', 'https']) {
      for (const [at, end] of [
        ['/length', 'fin'],
        ['/chunks', 'fin'],
        ...(scheme === 'https' ? [['/length', 'raw'], ['/chunks', 'raw']] : []),
        ['/length', 'reset'],
        ['/chunks', 'reset'],
        ['/chunk-cut', 'fin'],
        ['/head-only', 'fin'],
        ['/chunks-none', 'fin'],
        ['/head-status', 'fin'],
        ['/head-name', 'fin'],
        ['/head-value', 'fin'],
        ['/head-length', 'fin'],
        ['/head-line', 'fin'],
        ['/empty-close', 'fin'],
        ['/empty-length', 'fin'],
        ['/empty-403', 'fin'],
        ['/gzip-length', 'fin'],
        ['/close', 'fin'],
        ['/cacheable', 'fin'],
        ['/cacheable', 'fin'],
        ['/whole-length', 'fin'],
        ['/whole-chunks', 'fin'],
        ['/whole-gzip', 'fin'],
        ['/whole-cacheable', 'fin'],
        ['/whole-cacheable', 'fin'],
      ]) {
        await visit(`${scheme}://cut.kage.test${at ?? ''}?end=${end ?? ''}`);
      }
    }
    for (const at of [
      '/whole-length',
      '/whole-none',
      '/empty-none',
      '/length?end=session',
      '/none?end=session',
      '/length?end=stream',
      '/length?end=reset-stream',
      '/none?end=reset-stream',
    ]) {
      await visit(`https://h2.kage.test${at}`);
    }
    await context.close();
    process.exitCode = 0;
  });
}
