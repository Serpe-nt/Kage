// A small site that counts, for the tries of the lane `server`:
//
//   serve try-a.test "${HERE}/site.mjs"        then http://try-a.test/...
//
//   /                      a page with a link to /form and to /page/1
//   /page/<n>[?ms=]        page n of a chain, answered after `ms`
//   /form[?ms=&sent=]      a text field #name, a select #kind and a button #send;
//                          the form posts to /send?ms=<sent>
//   /send                  takes the form (POST), counts it, answers after `ms`
//   /status/<code>         a page with that status
//   /moved?to=             302 to `to`
//   /file[?bytes=]         a file to save
//   /__log                 every request as JSON: [{ n, at, method, url, body }]
//   /__forms               how many forms came, a bare number
//
// The log is this process's: `docker restart` empties it, so do not. It prints
// each request as one line too (`served try-a.test`).
import http from 'node:http';

const log = [];
const html = (title, body) =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title></head><body><h1>${title}</h1>${body}` +
  '<p>The harbour was quiet in the morning, and the letters lay on the kitchen table beside the lamp until somebody came to read them.</p></body></html>';

http
  .createServer((req, res) => {
    const url = new URL(req.url, 'http://site');
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      if (url.pathname === '/__log' || url.pathname === '/__forms') {
        const forms = log.filter((one) => one.method === 'POST').length;
        res.end(url.pathname === '/__log' ? JSON.stringify(log) : String(forms));
        return;
      }
      const entry = { n: log.length + 1, at: new Date().toISOString(), method: req.method, url: req.url, body: Buffer.concat(chunks).toString('utf8').slice(0, 500) };
      log.push(entry);
      console.log(entry.at, entry.method, entry.url);
      const ms = Number(url.searchParams.get('ms') ?? '0');
      const send = (status, body, headers = {}) =>
        setTimeout(() => {
          res.writeHead(status, { 'content-type': 'text/html; charset=utf-8', ...headers });
          res.end(body);
        }, ms);
      const page = /^\/page\/(\d+)$/.exec(url.pathname);
      const status = /^\/status\/(\d{3})$/.exec(url.pathname);
      if (url.pathname === '/') send(200, html('Home', '<p><a id="form" href="/form">The form</a> <a id="next" href="/page/1">The first page</a></p>'));
      else if (page) send(200, html(`Page ${page[1]}`, `<p id="here">This is page ${page[1]}.</p><p><a id="next" href="/page/${Number(page[1]) + 1}">On</a></p>`));
      else if (url.pathname === '/form')
        send(200, html('Form', `<form method="post" action="/send?ms=${Number(url.searchParams.get('sent') ?? '0')}"><input id="name" name="name"> <select id="kind" name="kind"><option value="a">a</option><option value="b">b</option></select> <button id="send">Send</button></form>`));
      else if (url.pathname === '/send') send(200, html('Sent', '<p id="sent">It was taken.</p>'));
      else if (status) send(Number(status[1]), html(`Status ${status[1]}`, ''));
      else if (url.pathname === '/moved') send(302, '', { location: url.searchParams.get('to') ?? '/' });
      else if (url.pathname === '/file')
        send(200, Buffer.alloc(Number(url.searchParams.get('bytes') ?? '1000'), 'k'), { 'content-type': 'application/octet-stream', 'content-disposition': 'attachment; filename="report.bin"' });
      else send(404, html('Not here', ''));
    });
  })
  .listen(80, '0.0.0.0', () => console.log('listening'));
