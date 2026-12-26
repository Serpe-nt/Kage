#!/usr/bin/env node
// The residential proxy of tests/e2e/world.mjs, but for one thing: a site
// that breaks off in the middle of an answer breaks off for Kage too. The
// other one leaves the connection open, and Kage waits for its own limit.
//
//   node proxy.mjs --port 3128 --user U --pass P --allow host:port,host:port
import http from 'node:http';
import net from 'node:net';

const args = process.argv.slice(2);
const option = (name, fallback) => {
  const index = args.indexOf(`--${name}`);
  return index >= 0 && args[index + 1] !== undefined ? args[index + 1] : fallback;
};
const port = Number(option('port', '0'));

const expected = `Basic ${Buffer.from(`${option('user', '')}:${option('pass', '')}`).toString('base64')}`;
const allowed = new Set(option('allow', '').split(',').filter(Boolean));
/** Bytes per first target of a connection: what came in, what went out. */
const targets = {};
let refusedCredentials = 0;
let refusedTargets = 0;

const account = (socket) => {
  const target = socket.kageTarget ?? '(nothing asked)';
  const entry = (targets[target] ??= { connections: 0, bytes_in: 0, bytes_out: 0 });
  entry.connections += 1;
  entry.bytes_in += socket.bytesRead;
  entry.bytes_out += socket.bytesWritten;
};

const server = http.createServer((req, res) => {
  // Asked as a web server, not as a proxy: the counters.
  if ((req.url ?? '').startsWith('/')) {
    req.socket.kageTarget = '(stats)';
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ targets, refused_credentials: refusedCredentials, refused_targets: refusedTargets }));
    return;
  }
  let url;
  try {
    url = new URL(req.url);
  } catch {
    res.writeHead(400).end();
    return;
  }
  const target = `${url.hostname}:${url.port || '80'}`;
  req.socket.kageTarget ??= target;
  if (req.headers['proxy-authorization'] !== expected) {
    refusedCredentials += 1;
    res.writeHead(407, { 'proxy-authenticate': 'Basic realm="provider"', connection: 'close' }).end();
    return;
  }
  if (!allowed.has(target)) {
    refusedTargets += 1;
    res.writeHead(403, { connection: 'close' }).end();
    return;
  }
  const headers = { ...req.headers };
  delete headers['proxy-authorization'];
  delete headers['proxy-connection'];
  const upstream = http.request(
    { host: url.hostname, port: Number(url.port || 80), method: req.method, path: url.pathname + url.search, headers },
    (answer) => {
      try {
        res.writeHead(answer.statusCode ?? 502, answer.statusMessage, answer.rawHeaders);
      } catch {
        res.writeHead(502).end();
        answer.destroy();
        return;
      }
      answer.pipe(res);
      // A site that breaks off breaks off for the client too.
      answer.on('close', () => {
        if (!answer.complete) res.destroy();
      });
    },
  );
  upstream.on('error', () => {
    if (res.headersSent) res.destroy();
    else res.writeHead(502).end();
  });
  req.pipe(upstream);
});

server.on('connect', (req, socket, head) => {
  const target = req.url ?? '';
  socket.kageTarget ??= target;
  if (req.headers['proxy-authorization'] !== expected) {
    refusedCredentials += 1;
    socket.end('HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm="provider"\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  if (!allowed.has(target)) {
    refusedTargets += 1;
    socket.end('HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n');
    return;
  }
  const [host, targetPort] = target.split(':');
  const upstream = net.connect(Number(targetPort), host, () => {
    socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    upstream.write(head);
    upstream.pipe(socket);
    socket.pipe(upstream);
  });
  upstream.on('error', () => socket.end('HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n'));
  socket.on('error', () => upstream.destroy());
});

server.on('connection', (socket) => {
  socket.on('close', () => account(socket));
  socket.on('error', () => {});
});
server.listen(port, '0.0.0.0');

for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => process.exit(0));
