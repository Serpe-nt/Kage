// serve.mjs PORT OUT LABEL: serves page.html to the browser nobody drives, and writes what the pages said to OUT as it ends.
import { appendFileSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';

const [port, out, label] = process.argv.slice(2);
const page = readFileSync(new URL('./page.html', import.meta.url));
const others = {
  '/opened': '<title>opened</title>opened',
  '/closes': '<title>closes</title><script>setTimeout(close, 700)</script>',
};
const said = new Map();
process.on('SIGTERM', () => {
  for (const [run, { log }] of said) appendFileSync(out, `${JSON.stringify({ label, run, log })}\n`);
  process.exit(0);
});
createServer((request, response) => {
  const url = new URL(request.url, 'http://x');
  const run = url.searchParams.get('run') ?? '';
  if (url.pathname === '/top') {
    response.end(String(said.get(run)?.top ?? ''));
    return;
  }
  if (url.pathname !== '/say') {
    response.writeHead(200, { 'content-type': 'text/html' });
    response.end(others[url.pathname] ?? page);
    return;
  }
  let body = '';
  request.on('data', (chunk) => (body += chunk));
  request.on('end', () => {
    // Every report holds the whole log so far: the longest is the last.
    const report = JSON.parse(body);
    if (report.log.length >= (said.get(run)?.log.length ?? 0)) said.set(run, report);
    response.end();
  });
}).listen(Number(port), '127.0.0.1');
