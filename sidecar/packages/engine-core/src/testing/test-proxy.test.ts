import { once } from 'node:events';
import net, { type AddressInfo } from 'node:net';
import { describe, expect, it } from 'vitest';
import { startTestProxy } from './test-proxy.js';

/** A server on loopback that hands each connection over. */
async function listen(onConnection: (socket: net.Socket) => void): Promise<net.Server> {
  const server = net.createServer(onConnection);
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return server;
}

describe('the test proxy', () => {
  it.each([
    { framing: 'content-length: 4', body: 'body' },
    { framing: 'transfer-encoding: chunked', body: '4\r\nbody\r\n0\r\n\r\n' },
  ])(
    "passes a header's bytes on as they came, before any of the body ($framing)",
    async ({ framing, body }) => {
      // An o with two dots, in UTF-8 and in Latin-1.
      const line = Buffer.concat([
        Buffer.from('set-cookie: utf8-'),
        Buffer.from([0xc3, 0xb6]),
        Buffer.from('=1\r\nset-cookie: latin-'),
        Buffer.from([0xf6]),
        Buffer.from('=1\r\n'),
      ]);
      let sendBody: () => void = () => undefined;
      const site = await listen((socket) => {
        socket.on('error', () => undefined);
        socket.once('data', () => {
          socket.write(
            Buffer.concat([
              Buffer.from(`HTTP/1.1 200 OK\r\n${framing}\r\n`),
              line,
              Buffer.from('\r\n'),
            ]),
          );
          sendBody = () => void socket.write(body);
        });
      });
      const proxy = await startTestProxy({ httpPort: (site.address() as AddressInfo).port });
      const browser = net.connect(Number(new URL(proxy.server).port), '127.0.0.1');
      try {
        const key = Buffer.from(`${proxy.username}:${proxy.password}`).toString('base64');
        browser.write(
          `GET http://site.kage.test/ HTTP/1.1\r\nhost: site.kage.test\r\nproxy-authorization: Basic ${key}\r\n\r\n`,
        );
        let heard = Buffer.alloc(0);
        const until = async (end: string) => {
          while (!heard.includes(end)) {
            const [chunk] = (await once(browser, 'data')) as [Buffer];
            heard = Buffer.concat([heard, chunk]);
          }
        };
        // The site sends its body only once the browser has the whole head.
        await until('\r\n\r\n');
        expect(heard.includes(line), heard.toString('latin1')).toBe(true);
        expect(heard.toString('latin1').split('\r\n\r\n')[1]).toBe('');
        sendBody();
        await until(`\r\n\r\n${body}`);
      } finally {
        browser.destroy();
        await proxy.stop();
        site.close();
      }
    },
  );
});
