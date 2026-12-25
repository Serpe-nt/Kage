#!/usr/bin/env node
// The outside of a closed world (needs: outside), on an address of the runner
// that Kage takes for a public one. Nothing here reaches anybody.
//
//   node outside.mjs <address> <folder with leaf.pem, leaf.key> <log>
//
// - Names (udp 53): each of names.mjs is this address; no other name exists.
// - Sites (80 and 443): the echoes say from which address they were asked,
//   ipinfo.io says where that is, every other name has a page with some words.
//   A client 172.18.0.5 is told 11.18.0.5: public, its own, always the same.
// - For the try (8099): POST /__set {"host":"ipinfo.io","status":503,"body":"..",
//   "headers":{..},"never":true} is that host's answer from then on; POST /__reset.
// Every name asked for and every request is a line of the log.
import dgram from 'node:dgram';
import { appendFileSync, readFileSync } from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import { NAMES } from './names.mjs';

const [address, folder, file] = process.argv.slice(2);
const log = (entry) => appendFileSync(file, `${JSON.stringify({ at: new Date().toISOString(), ...entry })}\n`);
const known = (name) => NAMES.some((one) => (one.startsWith('.') ? name.endsWith(one) : name === one));
let set = {};
// What it was told to answer is lost with it: said here, and it starts again.
process.on('uncaughtException', (error) => {
  log({ died: String(error) });
  process.exit(1);
});

const names = dgram.createSocket('udp4');
names.on('message', (query, from) => {
  if (query.length < 17) return;
  const labels = [];
  let at = 12;
  while (at < query.length && query[at] !== 0) {
    labels.push(query.toString('latin1', at + 1, at + 1 + query[at]));
    at += query[at] + 1;
  }
  const end = at + 5;
  if (end > query.length) return;
  const name = labels.join('.').toLowerCase();
  const type = query.readUInt16BE(at + 1);
  const found = known(name);
  const answers = found && type === 1 ? 1 : 0;
  const head = Buffer.alloc(12);
  query.copy(head, 0, 0, 2);
  head.writeUInt16BE(found ? 0x8580 : 0x8583, 2);
  head.writeUInt16BE(1, 4);
  head.writeUInt16BE(answers, 6);
  const record = Buffer.from([0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, ...address.split('.').map(Number)]);
  names.send(Buffer.concat([head, query.subarray(12, end), ...(answers ? [record] : [])]), from.port, from.address);
  log({ name, type, from: from.address, found });
});
names.bind(53, address);

const page = (host) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${host}</title></head><body>
<h1>${host}</h1><p>This page stands in for a site of that name. It has a few sentences, so that there is something to read
on it, and a link or two, so that there is somewhere to go from here.</p><p>The second paragraph says as much as the first:
nothing of it matters, and a reader who scrolls down will find its end soon.</p>
<p><a href="/about">About this page</a> <a href="/more">More of the same</a></p></body></html>`;

const answer = (req, res) => {
  const host = String(req.headers.host ?? '').replace(/:\d+$/, '').toLowerCase();
  const from = req.socket.remoteAddress ?? '0.0.0.0';
  const seen = `11.${from.split('.').slice(1).join('.')}`;
  log({ scheme: req.socket.encrypted ? 'https' : 'http', method: req.method, host, url: req.url, from, agent: req.headers['user-agent'] });
  const wanted = set[host];
  if (wanted?.never) return;
  const send = (status, type, body, headers = {}) => res.writeHead(status, { 'content-type': type, ...headers }).end(body);
  if (wanted) send(wanted.status ?? 200, 'text/plain', wanted.body ?? '', wanted.headers);
  else if (['api.ipify.org', 'checkip.amazonaws.com', 'ipv4.webshare.io'].includes(host)) send(200, 'text/plain', `${seen}\n`);
  else if (host === 'ipinfo.io') {
    send(200, 'application/json', JSON.stringify({ ip: seen, city: 'Berlin', region: 'Berlin', country: 'DE', loc: '52.5244,13.4105', org: 'AS64500 Example Access', postal: '10115', timezone: 'Europe/Berlin' }));
  } else if (/^\/(favicon\.ico|robots\.txt)$/.test(req.url)) send(404, 'text/plain', 'not here\n');
  else send(200, 'text/html; charset=utf-8', page(host.replace(/[^a-z0-9.-]/g, '')));
};
http.createServer(answer).listen(80, address);
https
  .createServer({ cert: readFileSync(`${folder}/leaf.pem`), key: readFileSync(`${folder}/leaf.key`) }, answer)
  .on('tlsClientError', (error, socket) => log({ refused: error.code ?? error.message, name: socket.servername }))
  .listen(443, address);
http
  .createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => (body += chunk)).on('end', () => {
      try {
        if (req.url === '/__reset') set = {};
        else if (req.url === '/__set') {
          const { host, ...rest } = JSON.parse(body);
          if (!known(host)) throw new Error(`no such name: ${host}`);
          set[host] = rest;
        }
        res.end('ok');
      } catch (error) {
        res.writeHead(400).end(error.message);
      }
    });
  })
  .listen(8099, address);
