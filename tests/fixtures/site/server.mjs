#!/usr/bin/env node
// The fixture site (spec §21): a small web site that tests navigate instead
// of a real one. It has no dependencies, so the sidecar tests, the compose
// end-to-end suite and a person with `node` can all start it:
//
//   node tests/fixtures/site/server.mjs [--port 0] [--host 127.0.0.1] [--until-input-ends]
//
// With `--until-input-ends` it ends as soon as its standard input does. A
// starter that holds the other end of that pipe takes the site with it,
// however the starter itself ends (F442).
//
// It prints one line of JSON with the port it listens on. Besides its pages
// it keeps a log of every request it received, with the header lines in
// wire order, and of everything pages reported back; tests read both under
// /__kage/. Nothing here is a real site and nothing here contains personal
// data.
import { readFileSync } from 'node:fs';
import http from 'node:http';
import { fileURLToPath } from 'node:url';
import { gzipSync } from 'node:zlib';

import { consentRoute } from './consent.mjs';
import { crawlRoute } from './crawl.mjs';

const args = process.argv.slice(2);
const option = (name, fallback) => {
  const index = args.indexOf(`--${name}`);
  return index >= 0 && args[index + 1] !== undefined ? args[index + 1] : fallback;
};
const host = option('host', '127.0.0.1');
const port = Number(option('port', '0'));

const file = (name) => readFileSync(fileURLToPath(new URL(name, import.meta.url)), 'utf8');
const PROBE_PAGE = file('./probe/index.html');
const PROBE_FRAME = file('./probe/frame.html');
const PROBE_WORKER = file('./probe/worker.js');
const PROBE_SCOPE = file('./probe/scope.js');
const INPUT_PAGE = file('./input/index.html');
const ACTIVATION_PAGE = file('./activation/index.html');

/** Every request, oldest first. */
const requests = [];
/** Everything pages posted to /__kage/report, oldest first. */
const reports = [];
/** How often /twice was served since the last reset. */
let twice = 0;
/** How often /amount was served since the last reset. */
let amounts = 0;
/** How many of `/download?endless` a browser gave up. */
let givenUp = 0;
/** The `flip` names /spa has answered with its page once: every later answer is a `204`. */
const flipped = new Set();
/** How often /hangup closed the connection of each `as` since the last reset. */
const hungUp = new Map();

const page = (title, body, head = '') =>
  `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>${title}</title>${head}</head><body>${body}</body></html>`;

/** The same without a doctype, as many an old site has it: the browser shows it in its quirks mode (F684). */
const oldPage = (title, body, head) => page(title, body, head).replace('<!doctype html>', '');

const HOME = page(
  'Fixture home',
  `<h1 id="title">Fixture home</h1>
<p id="visits"></p>
<ul id="items"></ul>
<p><a id="next" href="/listing?page=2">next</a></p>
<img alt="" src="/pixel.png" width="1" height="1">
<script src="/app.js"></script>`,
);

const APP_JS = `(() => {
  const visits = (document.cookie.match(/(?:^|; )visits=(\\d+)/) || [])[1] || '0';
  document.getElementById('visits').textContent = 'visits: ' + visits;
  fetch('/api/items?source=fetch').then((r) => r.json()).then((data) => {
    for (const item of data.items) {
      const li = document.createElement('li');
      li.textContent = item.name;
      document.getElementById('items').appendChild(li);
    }
    document.body.setAttribute('data-items', String(data.items.length));
  });
  const xhr = new XMLHttpRequest();
  xhr.open('GET', '/api/time');
  xhr.setRequestHeader('X-Requested-With', 'XMLHttpRequest');
  xhr.send();
  fetch('/api/text');
  fetch('/api/binary');
})();`;

// A page that tells the server everything a script can notice about what is
// done to it from outside: events and DOM changes, those of its fields in a
// shadow root and in a frame, too (F354). `?cut` is taller than any picture
// Firefox draws.
const EVENTS_PAGE = page(
  'Events',
  `<h1>Events</h1><input style="color:green"><textarea></textarea><div contenteditable>text</div>
<div id="shadow"></div><iframe srcdoc="<!doctype html><title>frame</title><input>"></iframe>
<p id="tall" style="height:2600px">tall</p>
<script>
(() => {
  // The query string tells one load of this page from the next.
  const run = location.search.slice(1);
  const send = (what) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'events', run, what }));
  for (const type of ['resize', 'scroll', 'beforeprint', 'afterprint', 'visibilitychange', 'blur', 'focus', 'pagehide'])
    addEventListener(type, () => send(type));
  if (run === 'cut') document.getElementById('tall').style.height = '40000px';
  const shadow = document.getElementById('shadow').attachShadow({ mode: 'open' });
  shadow.innerHTML = '<input>';
  // The frame is there once the page has loaded.
  addEventListener('load', () => {
    document.body.setAttribute('data-ready', '1');
    const observer = new MutationObserver((records) => {
      for (const record of records) send('mutation:' + record.target.nodeName);
    });
    for (const root of [document, shadow, document.querySelector('iframe').contentDocument])
      observer.observe(root, { childList: true, subtree: true, attributes: true, characterData: true });
    send('ready');
  });
})();
</script>`,
);

const CHALLENGE_PAGE = page(
  'Just a moment...',
  `<h1>Checking your browser before accessing the fixture</h1>
<script>setTimeout(() => { document.cookie = 'fixture_clearance=1; path=/'; location.reload(); }, 1200);</script>`,
);

const STUCK_CHALLENGE_PAGE = page(
  'Just a moment...',
  '<h1>Checking your browser before accessing the fixture</h1><p>This one never resolves.</p>',
);

const STORAGE_PAGE = page(
  'Storage',
  `<h1>Storage</h1><script>
localStorage.setItem('seen', '1'); localStorage.setItem('theme', 'dark');
sessionStorage.setItem('step', '2');
document.body.setAttribute('data-ready', '1');
</script>`,
);

const CONSOLE_PAGE = page(
  'Console',
  `<h1>Console</h1><img alt="" src="/missing-image.png">
<script>
// What a detector does to find a debugger that serializes console arguments.
window.__stackReads = 0;
const probe = new Error('probe');
Object.defineProperty(probe, 'stack', { get() { window.__stackReads += 1; return ''; } });
console.debug(probe); console.error('an error text', probe);
setTimeout(() => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'console', stackReads: window.__stackReads })), 300);
</script>`,
);

// What a frame of this site sees of the storage it set as the first party,
// inside a page of another site (the Camoufox 156 milestone): a browser
// that partitions storage, as Firefox and Chrome do by default, shows the
// frame none of it. The page of the other site waits for the frame's word
// and reports it.
const PARTITION_SET_PAGE = page(
  'First party',
  `<h1>First party</h1><script>localStorage.setItem('kage_partition', 'first-party'); document.body.setAttribute('data-done', '1');</script>`,
);
const partitionTopPage = (frame) =>
  page(
    'Another site',
    `<h1>Another site</h1><script>
addEventListener('message', (event) => {
  if (!event.data || event.data.kagePartition !== true) return;
  navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'partition', cookie: event.data.cookie, stored: event.data.stored, access: event.data.access }));
  document.body.setAttribute('data-done', '1');
});
const frame = document.createElement('iframe');
frame.src = ${JSON.stringify(frame)};
document.body.appendChild(frame);
</script>`,
  );
const PARTITION_FRAME_PAGE = page(
  'Frame',
  `<script>(async () => {
  let access = null;
  try { access = await document.hasStorageAccess(); } catch (error) { access = 'throws ' + error.name; }
  let stored = null;
  try { stored = localStorage.getItem('kage_partition'); } catch (error) { stored = 'throws ' + error.name; }
  parent.postMessage({ kagePartition: true, cookie: document.cookie, stored, access }, '*');
})();</script>`,
);

// A window opened by the page itself, with nobody's click before it: the
// popup blocker of a browser nobody configured refuses it.
const POPUP_PAGE = page(
  'Popup',
  `<h1>Popup</h1><script>
let opened = null;
try { const win = window.open('about:blank', '_blank', 'width=300,height=200'); opened = win !== null; if (win) win.close(); } catch (error) { opened = 'throws ' + error.name; }
navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'popup', opened }));
document.body.setAttribute('data-done', '1');
</script>`,
);

// A page with a link that opens a tab, and an input, and the page that tab
// shows (F184): each tells the server every key and every press of a button
// it receives, so a test can say which page the persona's input reached.
const openerRecorder = (who) => `<script>
// In which order it told: one report may overtake another on its way to the site.
let reported = 0;
for (const type of ['keydown', 'mousedown']) {
  document.addEventListener(type, (event) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'opener', who: '${who}', type, key: event.key ?? null, into: event.target?.id ?? null, nth: ++reported })));
}
document.body.setAttribute('data-ready', '1');
</script>`;
const OPENER_PAGE = page(
  'Opener',
  `<h1>A page that opens a tab</h1>
<p><a id="blank" target="_blank" href="/opener/new" style="display:block;width:420px;height:90px;background:#ddd">Read the terms in a new tab</a></p>
<p><input id="q" style="display:block;width:520px;height:48px;font-size:24px"></p>
${openerRecorder('opener')}`,
);
/** How `/opens` asks for its window, by its `how`: a tab, or a window of its own size, which `moved` moves. */
const FEATURES = { noopener: 'noopener', sized: 'width=500,height=400', moved: 'width=500,height=400', 'sized-noopener': 'noopener,width=500,height=400' };

const OPENER_NEW_PAGE = page(
  'Opened',
  `<h1>The tab the link opened</h1>
<p><input id="other" style="display:block;width:520px;height:48px;margin-top:120px;font-size:24px"></p>
${openerRecorder('opened')}
<script>setInterval(() => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'opener', who: 'opened', type: 'alive', at: Date.now() })), 250);</script>`,
);

/** A page with a field that takes the focus as it loads. */
const HELP_PAGE = page(
  'Help',
  `<input id="other" autofocus style="position:fixed;inset:0;width:100%;height:100%">${openerRecorder('opened')}`,
);

// What a page reads of how its browser was started (the Chrome switch
// audit, ADR 0014): the automation flag, how much of the window the
// browser's own bars take (a bar over the page makes it more), and what the
// built-in AI APIs say they can do. The APIs are asked two seconds after
// `load`, on a page in the tests' persona's own language: at 0.6 of a CPU a
// call during Chrome's own work after a load (it detects the page's
// language to offer a translation) stalled the page's timers for half a
// minute in about one load of two, with the driver's switches and with
// Kage's alike; two seconds later it never did (measured in the switch
// audit).
const LAUNCH_PAGE = page(
  'Start',
  `<h1>Start</h1><p>Diese Seite liest, wie der Browser gestartet wurde, und meldet es. Niemand berührt sie.</p><script>
addEventListener('load', () => setTimeout(async () => {
  const timed = (promise) => Promise.race([promise, new Promise((resolve) => setTimeout(() => resolve('timeout'), 3000))]);
  const ai = {};
  for (const name of ['LanguageDetector', 'Summarizer', 'LanguageModel']) {
    try { ai[name] = globalThis[name] === undefined ? 'absent' : await timed(globalThis[name].availability()); } catch (error) { ai[name] = 'throws ' + error.name; }
  }
  navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'launch', webdriver: navigator.webdriver, chrome: outerHeight - innerHeight, secure: isSecureContext, ai }));
  document.body.setAttribute('data-done', '1');
}, 2000));
</script>`,
);

// Opens a WebRTC connection against the STUN server named in the query
// and reports which candidates were gathered. A test listens on that
// address to see whether anything left around the proxy.
const WEBRTC_PAGE = page(
  'WebRTC',
  `<h1>WebRTC</h1><script>
(async () => {
  const stun = new URLSearchParams(location.search).get('stun');
  const kinds = [];
  try {
    const peer = new RTCPeerConnection({ iceServers: [{ urls: 'stun:' + stun }] });
    peer.onicecandidate = (event) => { if (event.candidate) kinds.push(event.candidate.type); };
    peer.createDataChannel('probe');
    await peer.setLocalDescription(await peer.createOffer());
    await new Promise((resolve) => setTimeout(resolve, 2500));
    peer.close();
  } catch (error) {
    kinds.push('error:' + error);
  }
  navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'webrtc', candidates: kinds }));
  document.body.setAttribute('data-done', '1');
})();
</script>`,
);

// A page that changes its address without loading another document, as a
// single-page application does: one document under two addresses, and the
// browser's way back leads from one to the other without a request.
const SPA_PAGE = page(
  'Single page',
  `<h1 id="view">first view</h1>
<p><button id="push" type="button">second view</button></p>
<script>
(() => {
  const show = () => {
    document.getElementById('view').textContent = location.pathname === '/spa' ? 'first view' : 'second view';
  };
  document.getElementById('push').addEventListener('click', () => {
    history.pushState({ view: 2 }, '', '/spa/second?view=2');
    show();
  });
  addEventListener('popstate', show);
})();
</script>`,
);

// A page that tells the server how it was left (spec §13, follow-up F28):
// what its visitor did on it, and what the page saw before it went away.
// A link clicked by a hand shows the pointer arriving, a button going down
// and up and a trusted click; an address typed into the browser shows none
// of that. The run in the query tells one load from the next.
const LEAVE_RECORDER = `<script>
(() => {
  const run = new URLSearchParams(location.search).get('run') || '';
  const events = [];
  let moves = 0, firstMove = null, lastMove = null, wheels = 0;
  const note = (type, more) => events.push({ type, t: Math.round(performance.now()), ...more });
  addEventListener('mousemove', (event) => {
    moves += 1;
    const t = Math.round(performance.now());
    firstMove ??= t;
    lastMove = t;
    if (!event.isTrusted) note('untrusted-mousemove');
  }, true);
  addEventListener('wheel', () => { wheels += 1; }, { capture: true, passive: true });
  for (const type of ['mousedown', 'mouseup', 'click', 'keydown', 'keyup'])
    addEventListener(type, (event) => note(type, { trusted: event.isTrusted, target: event.target && event.target.id || null, key: event.key || null }), true);
  document.documentElement.addEventListener('mouseleave', () => note('mouseleave'));
  for (const type of ['blur', 'focus', 'beforeunload'])
    addEventListener(type, () => note(type));
  document.addEventListener('visibilitychange', () => note('visibilitychange', { state: document.visibilityState }));
  addEventListener('pagehide', (event) => {
    note('pagehide', { persisted: event.persisted });
    navigator.sendBeacon('/__kage/report', JSON.stringify({
      page: 'leave', run, events, moves, firstMove, lastMove, wheels,
      scrollY: Math.round(scrollY), activation: navigator.userActivation ? navigator.userActivation.hasBeenActive : null,
    }));
  });
  document.body.setAttribute('data-ready', '1');
})();
</script>`;

const LEAVE_PAGE = page(
  'Leave',
  `<h1 id="title">A page to leave</h1>
<p>${'A line of text to rest the eyes on. '.repeat(12)}</p>
<p><a id="next" href="/landing?from=leave">The next page</a></p>
<p style="height:1400px">below</p>
<p><a id="below" href="/landing?from=below">A link further down</a></p>
${LEAVE_RECORDER}`,
);

// The recorder on a page that puts its link at the top edge of the window
// when it is at its end, whatever the window's height (F164): what follows
// the link is a window's height less 13 pixels, so the link's middle lies
// about 4 pixels below the top of the window, in the band where a hand
// looks before it goes. Opened as #end, the page is at its end. A persona with a window 1481 pixels
// high met the reading room's link there, and the hand gave up on it.
const LEAVE_EDGE_PAGE = page(
  'Leave, the link at the edge',
  `<div style="height:150vh">A page read to its end.</div>
<a id="edge" href="/landing?from=edge" style="display:block;height:18px;line-height:18px">At the top edge</a>
<div style="height:calc(100vh - 13px)"></div><div id="end"></div>
${LEAVE_RECORDER}`,
  '<style>html, body { margin: 0; padding: 0; }</style>',
);

// The same recorder on a page whose links are not what a list of links
// makes of them (follow-up F28): one that runs over the end of a line, so
// that the rectangle around it holds text that is no part of it; one that
// lies under something else; one that opens another tab; one the page
// answers itself, by drawing another view under another address without
// loading a document; and one the browser answers by saving a file.
const LEAVE_ODD_PAGE = page(
  'Leave, the odd links',
  `<h1 id="title">A page with odd links</h1>
<p id="narrow" style="width:15em;line-height:1.6">A few words stand before it on the line, and then <a id="wrapped" href="/landing?from=wrapped">a link whose words run on past the end of the line and into the next</a>, and more words after it.</p>
<p style="position:relative;width:14em"><a id="covered" href="/landing?from=covered">A link under a cover</a><span id="cover" style="position:absolute;top:0;left:0;right:0;bottom:0;background:#fff"></span></p>
<p><a id="other-tab" target="_blank" href="/landing?from=tab">A link that opens another tab</a></p>
<p><a id="soft" href="/landing?from=soft">A link the page answers itself</a></p>
<p><a id="file" href="/download?from=odd">A link to a file the browser saves</a></p>
<p><a id="nc204" href="/no-content?status=204">A link answered with no content</a> <a id="nc205" href="/no-content?status=205">and one answered to reset the form</a> <a id="ncvia" href="/no-content/after-redirect?delay=600">and one sent on to no content</a></p>
<p id="view">first view</p>
<script>
document.getElementById('soft').addEventListener('click', (event) => {
  event.preventDefault();
  history.pushState({ view: 2 }, '', '/leave/odd/second?view=2');
  document.getElementById('view').textContent = 'second view';
});
</script>
${LEAVE_RECORDER}`,
);

// Answers a click on a link with a file of a frame's, or of its own making.
const SAVING_LINKS = `document.querySelector('[href$="?frame"]').addEventListener('click', (event) => {
  event.preventDefault();
  const frame = document.body.appendChild(document.createElement('iframe'));
  frame.hidden = true;
  frame.src = '/download?in-frame';
});
document.querySelector('[href$="?blob"]').addEventListener('click', (event) => {
  event.preventDefault();
  const made = document.createElement('a');
  made.href = URL.createObjectURL(new Blob(['file body']));
  made.download = 'file.bin';
  made.click();
});`;

// A page for whoever lists the links of a document (spec §13): every way
// a link can be in a document and not before a reader's eyes, and what a
// link carries besides its address. `?many=N` adds N links more.
const linksPage = (url) => {
  const many = Math.min(20_000, Number(url.searchParams.get('many') ?? '0'));
  const more = Array.from({ length: many }, (_unused, index) => `<a href="/links/n/${index}">${index}</a>`).join(' ');
  return page(
    'Links',
    `<header id="top"><a id="in-header" href="/links/header">In the header</a></header>
<div role="Navigation"><a id="in-role" href="/links/role">In what plays a navigation</a></div>
<main>
<p><a id="plain" href="/links/plain">  A   plain
  link </a> and <a id="rel" rel="NoFollow  noopener UGC" href="/links/rel">one with a rel</a>.</p>
<div><a id="block" href="/links/block"><div>A block inside a link</div></a></div>
<p><a id="image" href="/links/image"><img alt="" src="/pixel.png" width="24" height="24"></a></p>
<p><a id="empty" href="/links/empty"></a></p>
<p><a id="long" href="/links/long">${'word '.repeat(60)}</a></p>
<p><a id="pair" href="/links/pair">${'x'.repeat(199)}\u{1F600} tail</a></p>
<p><a id="blank" target="_blank" href="/links/blank">In another tab</a></p>
<p style="visibility:hidden"><a id="veiled" href="/links/veiled">Inside what is hidden</a> <a id="unveiled" style="visibility:visible" href="/links/unveiled">Shown again inside it</a></p>
<div style="opacity:0"><p><a id="faded" href="/links/faded">Inside what is transparent</a></p></div>
<p><a id="self-faded" style="opacity:0" href="/links/self-faded">Transparent itself</a></p>
<p><a id="collapsed" style="display:inline-block;width:0;height:0;overflow:hidden" href="/links/collapsed">Without a box</a></p>
<p><a id="above" style="position:absolute;top:-500px;left:0" href="/links/above">Above the page</a></p>
<p><a id="far-right" style="position:absolute;left:3000px;top:40px" href="/links/far-right">Far to the right, where the page scrolls to</a></p>
<p><a id="mail" href="mailto:nobody@fixture.invalid">A mail address</a> <a id="phone" href="tel:+10000000000">A number</a> <a id="named" name="place">No address at all</a> <a id="self" href="">This page</a> <a id="up" href="#top">Up</a></p>
<p><svg width="120" height="24"><a id="drawn" href="/links/drawn"><text x="0" y="16">Drawn</text></a></svg></p>
</main>
<aside><a id="in-aside" href="/links/aside">In the margin</a></aside>
<footer><a id="in-footer" href="/links/footer">In the footer</a></footer>
<p id="more">${more}</p>`,
  );
};

// A page whose script nests its text ten thousand elements deep, as a
// browser builds it (F97): deeper than a static page gets through
// Chromium's parser, and deeper than a walk that called itself once per
// level could read on a worker's stack. The page measures how deep its
// text stands and writes the depth into its title, so that whoever reads
// the document the browser handed back can see it arrived deep. `?depth=N`
// chooses another depth. Firefox hands the page back in a second or two at
// any of these depths; Chromium's sidecar does not answer the navigation
// in time even at 2000 (measured 2026-10-31, a finding of its own).
const deepPage = (url) => {
  const depth = Math.min(50_000, Math.max(1, Number(url.searchParams.get('depth') ?? '10000') || 1));
  const words = Array.from({ length: 100 }, (_unused, index) => `word${index}`).join(' ');
  return page(
    'Deep',
    `<main id="main"></main>
<script>
(() => {
  let holder = document.getElementById('main');
  for (let level = 0; level < ${depth}; level += 1) {
    const inner = document.createElement('div');
    holder.appendChild(inner);
    holder = inner;
  }
  const text = document.createElement('p');
  text.textContent = ${JSON.stringify(words)};
  holder.appendChild(text);
  let measured = 0;
  for (let node = text; node !== null && node !== document.body; node = node.parentElement) {
    measured += 1;
  }
  document.title = 'Deep ' + measured;
})();
</script>`,
  );
};

// The 1x1 transparent PNG.
const PIXEL = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=',
  'base64',
);

const headerPairs = (req) => {
  const pairs = [];
  for (let index = 0; index < req.rawHeaders.length; index += 2) {
    pairs.push([req.rawHeaders[index], req.rawHeaders[index + 1]]);
  }
  return pairs;
};

/** What the answers to an open `/jar` page's questions set. */
let jarNews = [];
/** The `Set-Cookie` lines of `set=name:value[:max-age]` parameters; an age of 0 deletes. */
const jarCookies = (url) =>
  url.searchParams.getAll('set').map((entry) => {
    const [name, value, age = '3600'] = entry.split(':');
    return `${name}=${value}; Path=/; Max-Age=${age}; SameSite=Lax`;
  });
const JAR_PAGE = page(
  'Jar',
  `<h1>Jar</h1><script>setInterval(() => { fetch('/jar/poll').catch(() => {}); }, 400);</script>`,
);

const cookieOf = (req, name) =>
  (req.headers.cookie ?? '')
    .split(/;\s*/)
    .map((part) => part.split('='))
    .find(([key]) => key === name)?.[1] ?? null;

/** Text as the value of an HTML attribute in double quotes. */
const attribute = (text) =>
  text.replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
const send = (res, status, type, body, headers = {}) => {
  res.writeHead(status, { 'content-type': type, ...headers });
  res.end(body);
};
const html = (res, body, headers = {}, status = 200) =>
  send(res, status, 'text/html; charset=utf-8', body, headers);
const json = (res, value, headers = {}) =>
  send(res, 200, 'application/json', JSON.stringify(value), headers);

/** Puts the headers of the request that fetched a document into the document. */
const withHeaders = (template, req) =>
  template.replace('/*KAGE_REQUEST_HEADERS*/null', JSON.stringify(headerPairs(req)));

/**
 * Pages written in a legacy encoding (F100): what a browser reads of them
 * is what the http path must read. A page in ISO-8859-1 that says so in its
 * header or in its <meta> only, with a link to a page whose name is not
 * ASCII (its bytes are Latin-1, a browser asks for /legacy/f%C3%BCr), and
 * a page in Shift_JIS that says so in its <meta>.
 */
const LEGACY_WORDS = Array.from({ length: 120 }, (_, n) => `wort${n}`).join(' ');
const latin1Page = (head) =>
  Buffer.from(
    `<!doctype html><html lang="de"><head>${head}<title>Café</title></head><body><main><article>` +
      `<h1>Café Müller</h1><p>Straße München ${LEGACY_WORDS}</p>` +
      `<p><a href="/legacy/für">für</a></p></article></main></body></html>`,
    'latin1',
  );
const SHIFT_JIS_TITLE = Buffer.from([0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea]);
const shiftJisPage = () =>
  Buffer.concat([
    Buffer.from('<!doctype html><html lang="ja"><head><meta charset="shift_jis"><title>'),
    SHIFT_JIS_TITLE,
    Buffer.from('</title></head><body><main><article><h1>'),
    SHIFT_JIS_TITLE,
    Buffer.from(`</h1><p>${LEGACY_WORDS}</p></article></main></body></html>`),
  ]);

/**
 * The decoding edges of F160, F161 and F172: a windows-1252 page whose
 * script holds a `<meta charset=utf-8>` before its own `<meta>`; one whose
 * `<meta>` comes after a head of more than 1024 bytes; a page in UTF-8 that
 * declares nothing, which both browsers read as windows-1252; one in
 * Shift_JIS that declares nothing, which a browser's detector names; and a
 * Latin-1 link whose query a browser writes in Latin-1.
 */
const LONG_SCRIPT = `<script>${'var x = 1;\n'.repeat(150)}</script>`;
const scriptedPage = () =>
  latin1Page('<script>var t = "<meta charset=utf-8>";</script><meta charset="windows-1252">');
const lateMetaPage = () => latin1Page(`${LONG_SCRIPT}<meta charset="iso-8859-1">`);
const undeclaredUtf8Page = () =>
  Buffer.from(
    `<!doctype html><html lang="de"><head><title>Café</title></head><body><main><article>` +
      `<h1>Café Müller</h1><p>Straße München ${LEGACY_WORDS}</p></article></main></body></html>`,
    'utf8',
  );
const undeclaredShiftJisPage = () =>
  Buffer.concat([
    Buffer.from('<!doctype html><html lang="ja"><head><title>'),
    SHIFT_JIS_TITLE,
    Buffer.from('</title></head><body><main><article><h1>'),
    SHIFT_JIS_TITLE,
    Buffer.from('</h1><p>'),
    Buffer.concat(Array.from({ length: 40 }, () => SHIFT_JIS_TITLE)),
    Buffer.from(` ${LEGACY_WORDS}</p></article></main></body></html>`),
  ]);
const queryPage = () =>
  Buffer.from(
    `<!doctype html><html lang="de"><head><meta charset="iso-8859-1"><title>Suche</title></head><body><main><article>` +
      `<h1>Suche</h1><p>${LEGACY_WORDS}</p><p><a href="/legacy/suche?q=für">für</a></p></article></main></body></html>`,
    'latin1',
  );

/**
 * Pages whose very bytes are the test's (F565, F566): each is `word` in its
 * encoding, in a page of plain ASCII, and is titled so by a browser that
 * reads it rightly.
 */
const inBytes = (word, head = '') =>
  Buffer.concat([
    Buffer.from(`<!doctype html><html><head>${head}<title>`),
    Buffer.from(word, 'hex'),
    Buffer.from('</title></head><body><h1>Bytes</h1></body></html>'),
  ]);
const inUtf16 = (text) => Buffer.from(`<!doctype html><html><head><title>${text}</title></head><body></body></html>`, 'utf16le');
const PRIVET_KOI8 = 'f0d2c9d7c5d4';
const MARK = Buffer.from('efbbbf', 'hex');
const encodedPages = {
  koi8: ['text/html; charset=koi8-r', inBytes(PRIVET_KOI8)],
  'koi8-gzip': ['text/html', inBytes(PRIVET_KOI8, '<meta charset="koi8-r">'), 'gzip'],
  'euc-jp': ['text/html; charset=euc-jp', inBytes('c6fccbdcb8ec')],
  gb18030: ['text/html; charset=gb18030', inBytes('d6d0cec495328236')],
  'iso-2022-jp': ['text/html; charset=iso-2022-jp', inBytes('1b2442467c4b5c386c1b2842')],
  'utf-16-marked': ['text/html', Buffer.concat([Buffer.from('fffe', 'hex'), inUtf16('Привет')])],
  'utf-16be': ['text/html; charset=utf-16be', inUtf16('Привет').swap16()],
  'utf-8-marked': ['text/html; charset=windows-1252', Buffer.concat([MARK, inBytes('d09fd180d0b8d0b2d0b5d182')])],
  'utf-8-broken': ['text/html; charset=utf-8', inBytes('d09fff')],
};
const encodedPage = ([type, body, coding]) => (_req, res) =>
  send(res, 200, type, coding === 'gzip' ? gzipSync(body) : body, coding === undefined ? {} : { 'content-encoding': coding });

// A page whose link, or whose button by its script, shows one tab by its name
// each time (F531), `after` milliseconds later by `#late`, and the page that
// tab shows. Both tell which input reached them, and the first what it is told
// of its focus and of being shown.
const NAMED_TAB_PAGE = page(
  'Named',
  `<style>a,button{display:block;width:420px;height:60px;margin:12px 0;background:#ddd}</style>
<a id="link" target="help" href="/named-tab/help">Help</a><button id="script">Help</button><button id="late">Help, later</button>
<button id="count">Count</button><input id="q" style="width:520px;height:48px;font-size:24px"><input id="own" style="display:block;width:520px;height:48px;font-size:24px">
<iframe id="frame" src="http://qa.kage.test/named-tab/frame" style="display:block;width:420px;height:60px"></iframe>${openerRecorder('opener')}<script>
const help = () => window.open('/named-tab/help', 'help');
script.addEventListener('click', help);
late.addEventListener('click', () => setTimeout(help, 700));
own.addEventListener('keydown', help, { once: true });
for (const type of ['blur', 'focus', 'visibilitychange', 'mousedown']) addEventListener(type, (event) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'opener', who: 'seen', type, at: Date.now(), target: event.target === window ? 'window' : event.target.id || event.target.nodeName })), true);
</script>`,
);

// Pages with one element to go to, `#t`, that shows in a way of its own, or
// not (F526, F527). `#other` is what a press must not reach.
const VEIL = 'position:fixed;inset:0;background:#0009';
/**
 * Selects of every kind a form has, for a flow's `select` (F528). Each is
 * `#s`, in a form of its own whose button sends it to `/chosen`.
 */
const optionsOf = (list) => list.map(([value, more = '']) => `<option value="${value}" ${more}>${value || 'Choose'}</option>`).join('');
const eightOptions = optionsOf([...'abcdefgh'].map((value) => [value]));
/** `count` options, each with its number: as its words, or as its value alone. */
const numbered = (count, first, words) =>
  Array.from({ length: count }, (_, nth) => words(first + nth)).map((said) => `<option value="${said}">${said}</option>`);
const SELECT_PAGES = {
  // Long lists (F698): what is chosen at first is far from what a test chooses.
  years: `<select id="s" name="s">${numbered(240, 1790, String).join('')}</select>`,
  items: `<select id="s" name="s">${numbered(240, 1, (nth) => `Item ${nth}`).join('').replace('"Item 150"', '"Item 150" selected')}</select>`,
  lands: `<select id="s" name="s">${numbered(60, 1, (nth) => `Oblast ${nth}`).join('')}${optionsOf([['Oman'], ['Orkney', 'disabled'], ['Österreich'], ['Osterinsel'], ['Palau']])}</select>`,
  same: `<select id="s" name="s">${numbered(240, 0, String).join('').replace(/>[0-9]+</g, '>The same<')}</select>`,
  separator: `<select id="s" name="s">${optionsOf([[''], ['us'], ['gb'], ['-', 'disabled'], ['at'], ['be'], ['de']])}</select>`,
  holder: `<select id="s" name="s">${optionsOf([['', 'disabled selected'], ['x'], ['y']])}</select>`,
  hidden: `<select id="s" name="s">${optionsOf([[''], ['at'], ['be', 'hidden'], ['dk'], ['fr'], ['it']])}</select>`,
  group: `<select id="s" name="s">${optionsOf([['']])}<optgroup label="This week" disabled>${optionsOf([['mon'], ['tue']])}</optgroup><optgroup label="Next week">${optionsOf([['wed'], ['thu'], ['fri']])}</optgroup></select>`,
  up: `<select id="s" name="s">${optionsOf([['a'], ['b', 'disabled'], ['c'], ['d', 'selected']])}</select>`,
  multiple: `<select id="s" name="s" multiple>${eightOptions}</select>`,
  sized: `<select id="s" name="s" size="3">${eightOptions}</select>`,
  // Off until the page filled it.
  later: `<select id="s" name="s" disabled><option value="">Choose a country first</option></select>
<script>setTimeout(() => { s.innerHTML = '<option value="">Choose</option><option value="vie">Vienna</option><option value="gra">Graz</option>'; s.disabled = false; }, 4000);</script>`,
  off: `<select id="s" name="s" disabled>${optionsOf([[''], ['a']])}</select>`,
  // The page has the choice, and takes it away again.
  back: `<select id="s" name="s" onchange="had.textContent += this.value; this.value = ''">${optionsOf([[''], ['a'], ['b']])}</select>`,
  anew: `<div id="w"><select id="s" name="s" onchange="had.textContent += this.value; w.innerHTML = '<select id=s><option value=other>other</select>'">${optionsOf([[''], ['a'], ['b']])}</select></div>`,
  leaves: `<select id="s" name="s" onchange="location.href = '/chosen?s=' + this.value">${optionsOf([[''], ['a'], ['b']])}</select>`,
  // An entry comes before the wanted one as the list opens.
  grows: `<select id="s" name="s" onmousedown="this.options[0].after(new Option('new', 'new'))">${optionsOf([[''], ['a'], ['b'], ['c']])}</select>`,
};

/** Fields a `type` goes to (F529, F532, F544): each is `#f`, and the page writes down what is in every one. */
const FIELD_PAGES = {
  plain: '<input id="f">',
  locked: '<input id="f" value="kept" readonly>',
  // Locked against what a browser fills in by itself: a click opens it.
  opens: '<input id="f" readonly onfocus="setTimeout(() => f.removeAttribute(\'readonly\'), 300)">',
  words: '<div id="f" style="width:300px;height:40px">No field at all</div>',
  within: '<div id="f" style="padding:10px;width:300px"><input name="q"></div>',
  // What only looks like a field brings the field itself.
  brings: '<div id="f" style="width:300px;height:40px;background:#eee" onclick="own.hidden = false; own.focus()">Search</div><input id="own" hidden>',
  // One that has the keys from the start: the press on what lies over it takes them, the page gives them back.
  returns: '<div style="position:relative;width:246px"><input id="own" autofocus style="width:240px;height:40px"><div id="f" style="position:absolute;inset:0" onclick="own.focus()">Your name</div></div>',
  // A button that leaves the keys where they are, as one over a text does.
  keeps: '<input id="own" autofocus><button id="f" type="button" style="display:block;margin-top:40px" onmousedown="event.preventDefault()">Bold</button>',
  // The same, the field given the keys as the hand comes.
  keepslate: '<input id="own"><button id="f" type="button" style="display:block;margin-top:40px" onpointerenter="own.focus()" onmousedown="event.preventDefault()">Bold</button>',
  // What holds a text already.
  filled: '<input id="f" value="old text">',
  mail: '<input id="f" type="email" value="old@example.org">',
  lines: '<textarea id="f" rows="3">old text\nin two lines</textarea>',
  editor: '<div id="f" contenteditable="true" style="width:300px;min-height:40px">old text</div>',
  emptyarea: '<textarea id="f" rows="3"></textarea>',
  // One whose page keeps Ctrl+A for itself.
  keepsall: '<input id="f" value="old text" onkeydown="if (event.ctrlKey || event.metaKey) event.preventDefault()">',
  hex: '<input id="f" style="width:900px" onbeforeinput="if (event.data && /[^0-9a-f]/.test(event.data)) { event.preventDefault(); refused.textContent = Number(refused.textContent) + 1; }"><span id="refused">0</span>',
  date: '<input id="f" type="date">',
  time: '<input id="f" type="time">',
  // A line of an editor that may have the keys already (F672), and a tag in one that takes no text.
  line: '<div id="own" contenteditable="true" style="width:300px"><p id="f">old text</p></div>',
  tag: '<div id="own" contenteditable="true" style="width:300px">old text <span id="f" contenteditable="false" onmousedown="event.preventDefault()">Tag</span></div>',
  colour: '<input id="c" type="color"><input id="f" style="display:block;margin-top:40px"><button id="b" type="button" onclick="this.textContent = \'pressed\'">Go</button>',
};

/** A button of which the site is told each click, and what becomes of it as the button of the mouse goes down. */
const slider = (down, click = '') =>
  `<button id="t" style="position:relative" onmousedown="${down}" onclick="navigator.sendBeacon('/chosen');${click}">Go</button>`;
/** The beginning of a part of the page that scrolls, with a list so high in it that scrolls by itself. */
const NESTED = (high) =>
  `<div style="height:240px;width:320px;overflow:auto;border:1px solid"><div style="height:${high}px;overflow:auto;background:#def"><div style="height:1200px">Rows</div></div>`;
const SEEN_PAGES = {
  // One that slides away under the button of the mouse (F700): the first time, and every time.
  slips: slider("this.style.left = '300px'"),
  runs: slider("this.style.left = this.style.left === '300px' ? '0' : '300px'"),
  // One that slides away once on a page that is busy as the button goes down, that asks for a page
  // that is none as it comes up (F736), or for another page, or that takes it out right after.
  lingers: slider("this.style.left = '300px'; const t = performance.now(); while (performance.now() - t < 300);"),
  asks: `${slider("this.style.left = '300px'")}<script>addEventListener('mouseup', () => { location.href = '/no-content?delay=500'; }, { once: true });</script>`,
  // Or that says nothing for longer than a second: the page asked for is none, or the page is busy (F739).
  asksslow: `${slider("this.style.left = '300px'")}<script>addEventListener('mouseup', () => { location.href = '/no-content?delay=1800'; }, { once: true });</script>`,
  stalls: slider("if (this.style.left === '300px') return; this.style.left = '300px'; const t = performance.now(); while (performance.now() - t < 1800);"),
  // One that stays where it is, a link, on a page that is busy from the press on (F741).
  slowlink: '<a id="t" href="/input/menu/none" onmousedown="const t = performance.now(); while (performance.now() - t < 4000);">Go</a>',
  leaves: `${slider("this.style.left = '300px'")}<script>addEventListener('mouseup', () => { location.href = '/input/menu/none'; }, { once: true });</script>`,
  goes: `${slider("this.style.left = '300px'")}<script>addEventListener('mouseup', () => setTimeout(() => t.remove(), 60));</script>`,
  // What a page makes of a press: moves what was clicked, puts it away, or lays something over it.
  jumps: slider('', "this.style.left = '300px'"),
  closes: slider("this.style.display = 'none'"),
  drops: `${slider('other.hidden = false')}<div id="other" hidden style="${VEIL}"></div>`,
  // What a person can press, and what lies over it is no obstacle.
  plain: '<button id="t">Go</button>',
  label: '<div style="position:relative"><input id="t" style="width:240px;height:40px"><label for="t" style="position:absolute;left:0;top:0;width:240px;height:46px">Your name</label></div>',
  words: '<div style="position:relative;width:246px"><input id="t" style="width:240px;height:40px"><span class="words" style="position:absolute;left:5px;top:12px" onclick="t.focus()">Search for what you like</span></div>',
  through: '<div style="position:relative;width:246px"><input id="t" style="width:240px;height:40px"><span style="position:absolute;inset:0;pointer-events:none">Search</span></div>',
  icon: '<button id="hit" style="padding:30px"><span id="t" style="pointer-events:none">Go</span></button>',
  card: '<div style="position:relative;width:300px;height:120px;border:1px solid"><h2 id="t">A card</h2><a id="hit" href="#read" style="position:absolute;inset:0"></a></div>',
  open: '<x-button><span id="t">Go</span></x-button><script>document.querySelector("x-button").attachShadow({ mode: "open" }).innerHTML = "<button style=\'position:relative;padding:20px\'><slot></slot><i style=\'position:absolute;inset:0;background:#0001\'></i></button>";</script>',
  closed: '<x-button><span id="t">Go</span></x-button><script>document.querySelector("x-button").attachShadow({ mode: "closed" }).innerHTML = "<button style=\'position:relative;padding:20px\'><slot></slot><i style=\'position:absolute;inset:0;background:#0001\'></i></button>";</script>',
  lines: '<p style="width:220px">Some words that stand before it, and <a id="t" href="#read">a link that goes over the end of its line</a>, and some after it.</p>',
  tall: '<div id="t" style="height:300vh;width:300px;background:#cde"></div>',
  // A menu that opens as the pointer comes to its place, and a button drawn only then.
  hover: '<style>#t{visibility:hidden}#row:hover #t{visibility:visible}</style><div id="row" style="padding:30px;background:#eee;width:300px"><button id="t">Remove</button></div>',
  // Another window over a part of it: the rest is pressed.
  part: '<button id="t" style="width:300px;height:140px">Go</button><div id="other" style="position:fixed;left:400px;top:0;width:400px;height:280px;background:#ccc"></div>',
  // What the wheel brings: from under a head, out of a list, out of a page that scrolls in a box.
  head: '<div id="other" style="position:fixed;z-index:2;left:0;right:0;top:0;height:140px;background:#ccc"></div><div style="height:1200px"></div><button id="t">Go</button><div style="height:3000px"></div><script>addEventListener("load", () => scrollTo(0, t.getBoundingClientRect().top + scrollY - 60));</script>',
  list: '<div style="height:240px;width:300px;overflow:auto;border:1px solid"><div style="height:1500px"></div><button id="t">Go</button><div style="height:400px"></div></div><button id="other" style="display:block;height:2400px;width:300px">Other</button>',
  // Beyond a long list that takes the wheel, on a page and in one that scrolls in a box.
  beyond: '<style>#at{position:static!important}</style><div style="height:90vh;width:88%;overflow:auto;border:1px solid"><div style="height:20000px">Room</div></div><div style="height:900px"></div><button id="t">Go</button><div style="height:900px"></div>',
  // Beyond a list that takes the wheel, in a part of the page that scrolls: with room below the list, and with none.
  inlist: `${NESTED(150)}<div style="height:500px">Room</div><button id="t">Go</button><div style="height:300px"></div></div>`,
  fulllist: `${NESTED(240)}<div style="height:200px">Room</div><button id="t">Go</button><div style="height:300px"></div></div>`,
  beyondapp: '<style>body{margin:0;overflow:hidden}#at{position:static!important}</style><main style="height:100vh;overflow:auto"><div style="height:90vh;width:88%;overflow:auto;border:1px solid"><div style="height:20000px">Room</div></div><div style="height:900px"></div><button id="t">Go</button><div style="height:900px"></div></main>',
  app: '<style>body{margin:0;overflow:hidden}#at{position:static!important}</style><main style="height:100vh;overflow:auto"><div style="height:6000px"></div><button id="t">Go</button><div style="height:900px"></div></main>',
  // What time brings: a veil that goes once the pointer was there a while, a button that comes, an advert that moves it.
  veil: `<button id="t">Go</button><div id="other" style="${VEIL}"></div><script>addEventListener("mousemove", ({ clientX, clientY }) => { if (Math.hypot(clientX - 417, clientY - 210) < 60) setTimeout(() => other.remove(), 1500); });</script>`,
  late: '<button id="t" style="display:none">Go</button><script>setTimeout(() => { t.style.display = ""; }, 5000);</script>',
  moved: '<button id="t" style="margin-top:150px">Go</button><script>addEventListener("mousemove", ({ clientX, clientY }) => { if (window.other || Math.hypot(clientX - 420, clientY - 370) > 200) return; const advert = document.createElement("a"); advert.id = "other"; advert.href = "#advert"; advert.style = "display:block;width:500px;height:260px;background:#fc9"; t.before(advert); });</script>',
  // A button that takes a press only after a while (F545), and one that never does.
  grey: '<button id="t" disabled>Go</button><script>setTimeout(() => { t.disabled = false; }, 5000);</script>',
  greyed: '<fieldset disabled><button id="t">Go</button></fieldset>',
  // A button and a link no press reaches: one until the page is ready, others to the end, by themselves or by a box around them.
  passing: '<button id="t" style="pointer-events:none">Go</button><script>setTimeout(() => { t.style.pointerEvents = ""; }, 5000);</script>',
  passed: '<a id="t" href="#read" style="pointer-events:none">Read on</a>',
  passedin: '<nav style="pointer-events:none"><a href="#read"><span id="t">Read on</span></a></nav>',
  // What acts for one: the link of the card it is in, a box whose script does and that shows a hand, and what is in it.
  passcard: '<a id="hit" href="#read" style="display:block;padding:30px;width:200px"><button id="t" style="pointer-events:none">Go</button></a>',
  passbox: '<div id="hit" style="cursor:pointer;padding:30px;width:200px"><button id="t" style="pointer-events:none">Go</button></div>',
  passfield: '<div id="hit" onclick="t.focus()" style="padding:30px;width:200px"><input id="t" style="pointer-events:none"></div>',
  passinner: '<a id="hit" href="#read" style="pointer-events:none"><span id="t" style="pointer-events:auto">Read on</span></a>',
  // A link in the label of a box that is off takes a press (F670), the words beside it none.
  terms: '<label><input type="checkbox" disabled> I accept <a id="t" href="#read">the terms</a></label>',
  offwords: '<label><input type="checkbox" disabled> <span id="t">I accept</span></label>',
  // A picture of which a box shows a strip, its middle cut off (F671), and one of which hardly anything shows.
  cropped: '<div style="height:90px;width:300px;overflow:hidden"><div id="t" style="height:500px;margin-top:-20px;background:#cde"></div></div>',
  peek: '<div style="height:90px;width:300px;overflow:hidden"><div style="height:78px"></div><div id="t" style="height:500px;background:#cde"></div></div>',
  croplist: '<div style="height:240px;width:320px;overflow:auto;border:1px solid"><div style="height:1500px"></div><div style="height:90px;width:300px;overflow:hidden"><div id="t" style="height:500px;margin-top:-20px;background:#cde"></div></div><div style="height:400px"></div></div>',
  // What nobody could press.
  covered: `<button id="t">Go</button><div id="other" style="${VEIL}"></div>`,
  dialog: '<button id="t">Go</button><dialog id="other"><p>Shall we?</p></dialog><script>addEventListener("load", () => other.showModal());</script>',
  hidden: '<button id="t" style="visibility:hidden">Go</button>',
  folded: '<div style="height:0;overflow:hidden"><button id="t">Go</button></div>',
  left: '<nav style="position:fixed;left:-320px;top:200px;width:300px"><button id="t">Go</button></nav>',
  right: '<div style="width:6000px"><button id="t" style="margin-left:5000px">Go</button></div>',
  foot: '<div style="height:900px"></div><button id="t">Go</button><div id="other" style="position:fixed;left:0;right:0;bottom:0;height:400px;background:#ccc"></div>',
};

// Pages to be scrolled (F530): a long one, an app whose document stands still
// and that scrolls in a box, with a list in it, and a long one with boxes that
// take the wheel. `#at` says how far down the page, or its box, is. They have
// hardly a word: a hand that rests to read would take minutes on them. And one
// with long lists of text at its side (F630), of which little shows.
const SCROLL_LIST = `<div style="height:420px;width:92%;margin:0 auto;overflow:auto;border:1px solid"><div style="height:2000px">Room</div></div>`;
const SCROLL_PAGES = {
  long: '<div style="height:4200px">Long</div><h2 id="low">Low</h2><div style="height:2400px"></div>',
  app: `<style>html,body{margin:0;height:100%;overflow:hidden}</style><header style="height:60px">App</header><main id="page" style="height:calc(100vh - 60px);overflow-y:auto"><div style="height:1800px">Room</div>${SCROLL_LIST}<div style="height:3600px"></div></main>`,
  boxes: `${SCROLL_LIST}<div style="height:160px"></div>`.repeat(12),
  // Laid out by places, as old pages are: nothing in it makes the document's element any higher.
  placed: '<div style="position:absolute;left:20px;top:0;width:600px;height:6600px">Placed</div>',
  lists: `<div style="height:420px;width:25%;overflow:auto;border:1px solid">${'<p style="margin:60px 0">Lamps, desks and chairs for a quiet room.</p>'.repeat(120)}</div><div style="height:160px"></div>`.repeat(12),
};

/** Pages with a picture to point at, `#t`, that something lies over (F669): of its own card, or of the page. */
const SHOP = '<style>.card{position:relative;width:300px;height:340px;border:1px solid}.card img{display:block;width:300px;height:230px;background:#cde}.lid{position:absolute;inset:0;background:#0002}</style>';
const cardOf = (id, more = '') => `<div class="card"><img ${id} alt="A lamp" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg'/%3E"><p>A lamp</p>${more}</div>`;
const PICTURE_PAGES = {
  tint: `${SHOP}${cardOf('id="t"', '<div class="lid"></div>')}`,
  drawn: `${SHOP}<style>.card::after{content:"";position:absolute;inset:0;background:linear-gradient(#0000,#0008)}</style>${cardOf('id="t"')}`,
  // One that comes with the pointer, over a picture that is a link.
  raised: `${SHOP}<style>.lid{display:none}.card:hover .lid{display:block}</style>${cardOf('id="t"', '<div class="lid"><button>Quick view</button></div>').replace(/<img[^>]*>/, '<a href="#read">$&</a>')}`,
  slides: `${SHOP}<style>.card{overflow:hidden}.lid{transform:translateY(100%);transition:transform .6s}.card:hover .lid{transform:none}</style>${cardOf('id="t"', '<div class="lid"></div>')}`,
  // What is in the way of the picture, and no part of it.
  behind: `${SHOP}${cardOf('id="t"')}<div id="other" style="${VEIL}"></div>`,
  menu: `${SHOP}<div style="position:relative;width:1000px;height:600px">${cardOf('id="t"')}<div id="other" style="position:absolute;left:0;top:0;width:700px;height:400px;background:#ccc">Lamps, desks</div></div>`,
  loading: `${SHOP}<div style="position:relative;display:flex;width:930px">${cardOf('id="t"')}${cardOf('')}${cardOf('')}<div id="other" class="lid"></div></div>`,
  stuck: `${SHOP}${cardOf('id="t"', '<div id="other" class="lid" style="position:fixed"></div>')}`,
  unseen: `${SHOP}<style>#t{visibility:hidden}</style>${cardOf('id="t"')}`,
};

/** Pages without a doctype (F684): each tells of the presses, the keys and the choices it hears. */
const OLD_PAGES = {
  plain: `<p><input id="f"></p><p><button id="b" type="button">Go</button></p><p><img id="i" alt="A lamp" src="/pixel.png" width="160" height="120"></p><div id="d" style="width:240px;height:40px;background:#eee">Open</div><p><select id="s">${optionsOf([[''], ['a'], ['b'], ['c']])}</select></p>`,
  // What really lies over an element does so here as well.
  covered: `<button id="b" type="button">Go</button><div id="other" style="${VEIL}"></div>`,
  // Far down, in a page that is laid out by places: the document's own element is no higher than the window.
  far: '<div style="position:absolute;left:20px;top:0;width:600px;height:5200px">Lamps<button id="b" type="button" style="position:absolute;left:0;top:4700px">Go</button></div>',
};

/** A PDF of one empty page and at least `most` bytes, most of them in a stream no page uses. */
const pdfOf = (most) => {
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] >>',
    `<< /Length ${most} >>\nstream\n${'\u00e9'.repeat(most)}\nendstream`,
  ];
  let text = '%PDF-1.4\n%\u00e2\u00e3\u00cf\u00d3\n';
  const places = objects.map((object, at) => {
    const place = text.length;
    text += `${at + 1} 0 obj\n${object}\nendobj\n`;
    return `${String(place).padStart(10, '0')} 00000 n \n`;
  });
  const table = text.length;
  text += `xref\n0 5\n0000000000 65535 f \n${places.join('')}trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n${table}\n%%EOF\n`;
  return Buffer.from(text, 'latin1');
};

const routes = {
  ...Object.fromEntries(Object.entries(encodedPages).map(([name, sent]) => [`/encoded/${name}`, encodedPage(sent)])),
  // One a browser keeps and asks for again (F178).
  '/encoded/kept': (req, res) => {
    const kept = { etag: '"e1"', 'cache-control': 'no-cache' };
    if (req.headers['if-none-match'] === '"e1"') {
      res.writeHead(304, kept);
      res.end();
      return;
    }
    send(res, 200, 'text/html; charset=koi8-r', inBytes(PRIVET_KOI8), kept);
  },
  // `pause` has it change its view for that many ms once it loaded: until then the browser draws nothing of it (F743).
  '/scrolls': (_req, res, url) =>
    html(
      res,
      (url.searchParams.has('old') ? oldPage : page)(
        'Scrolls',
        `<output id="at" style="position:fixed;right:0;bottom:0">0</output>${SCROLL_PAGES[url.searchParams.get('name') ?? 'long'] ?? ''}`,
        `<script>
const tell = () => {
  const box = document.getElementById('page') ?? document.scrollingElement;
  document.getElementById('at').textContent = String(box.scrollTop / (box.scrollHeight - box.clientHeight));
};
addEventListener('scroll', tell, true);
const pause = Number(new URLSearchParams(location.search).get('pause'));
if (pause > 0) addEventListener('load', () => document.startViewTransition?.(() => new Promise((done) => setTimeout(done, pause))));
</script>`,
      ),
    ),
  // A PDF to be shown, of `kb` or a few hundred bytes; its second half comes
  // `pauses` ms later, and a site with `parts` gives any part of it (F609).
  '/shown.pdf': async (req, res, url) => {
    const pdf = pdfOf(1000 * Number(url.searchParams.get('kb') ?? '0'));
    const [, from, to] = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range ?? '') ?? [];
    const parts = url.searchParams.has('parts');
    const part = parts && from !== undefined;
    const [first, end] = part ? [Number(from), to === '' ? pdf.length : Number(to) + 1] : [0, pdf.length];
    const body = pdf.subarray(first, end);
    res.writeHead(part ? 206 : 200, {
      'content-type': 'application/pdf',
      'content-length': String(body.length),
      ...(parts ? { 'accept-ranges': 'bytes' } : {}),
      ...(part ? { 'content-range': `bytes ${first}-${first + body.length - 1}/${pdf.length}` } : {}),
    });
    const pause = Number(url.searchParams.get('pauses') ?? '0');
    if (pause > 0 && !part) {
      res.write(body.subarray(0, body.length >> 1));
      await new Promise((resolve) => setTimeout(resolve, pause));
      res.end(body.subarray(body.length >> 1));
      return;
    }
    res.end(body);
  },
  '/legacy/scripted': (_req, res) => send(res, 200, 'text/html', scriptedPage()),
  '/legacy/late-meta': (_req, res) => send(res, 200, 'text/html', lateMetaPage()),
  '/legacy/undeclared-utf8': (_req, res) => send(res, 200, 'text/html', undeclaredUtf8Page()),
  '/legacy/undeclared-sjis': (_req, res) => send(res, 200, 'text/html', undeclaredShiftJisPage()),
  '/legacy/query': (_req, res) => send(res, 200, 'text/html', queryPage()),
  '/legacy/latin1': (_req, res) => send(res, 200, 'text/html; charset=iso-8859-1', latin1Page('')),
  '/legacy/latin1-meta': (_req, res) => send(res, 200, 'text/html', latin1Page('<meta charset="iso-8859-1">')),
  '/legacy/f%C3%BCr': (_req, res) => html(res, page('Für', `<main><article><h1>Für</h1><p>${LEGACY_WORDS}</p></article></main>`)),
  '/legacy/sjis': (_req, res) => send(res, 200, 'text/html', shiftJisPage()),
  '/': (req, res) => {
    const visits = Number(cookieOf(req, 'visits') ?? '0') + 1;
    html(res, HOME, { 'set-cookie': `visits=${visits}; Path=/; Max-Age=86400; SameSite=Lax` });
  },
  '/app.js': (_req, res) => send(res, 200, 'text/javascript', APP_JS, { 'cache-control': 'max-age=600' }),
  '/pixel.png': (_req, res) => send(res, 200, 'image/png', PIXEL, { 'cache-control': 'max-age=600' }),
  '/api/items': (_req, res) => json(res, { items: [{ name: 'alpha' }, { name: 'beta' }, { name: 'gamma' }] }),
  '/api/time': (_req, res) => json(res, { now: '2026-10-09T12:00:00Z' }, { 'content-type': 'application/json; charset=utf-8' }),
  '/api/text': (_req, res) => send(res, 200, 'text/plain', 'plain text, not wanted by a JSON filter'),
  '/api/binary': (_req, res) => send(res, 200, 'application/octet-stream', Buffer.from([0x00, 0xff, 0xfe, 0x80])),
  '/api/large': (_req, res) => json(res, { blob: 'x'.repeat(50_000) }),
  '/listing': (req, res, url) =>
    html(res, page(`Listing, page ${url.searchParams.get('page') ?? '1'}`, `<h1>Listing</h1><p id="referer">${req.headers.referer ?? 'none'}</p>`)),
  '/redirect/a': (_req, res) => send(res, 302, 'text/plain', '', { location: '/redirect/b' }),
  '/redirect/b': (_req, res) => send(res, 301, 'text/plain', '', { location: '/landing?from=redirect' }),
  // It leads round to itself, whoever asks.
  '/redirect/circle': (_req, res) => send(res, 302, 'text/plain', '', { location: '/redirect/circle' }),
  '/redirect/loopback': (_req, res) => send(res, 302, 'text/plain', '', { location: 'http://127.0.0.1:9/never' }),
  // A redirect to `to` that answers only after `ms` milliseconds (the
  // second review of #112).
  '/redirect/slow': (_req, res, url) => {
    const timer = setTimeout(() => send(res, 302, 'text/plain', '', { location: url.searchParams.get('to') ?? '/landing' }), Number(url.searchParams.get('ms') ?? '1000'));
    res.on('close', () => clearTimeout(timer));
  },
  // A redirect's status with an empty `Location` and a page: Chrome shows
  // the page, Firefox its own error page (the third review of #112).
  '/redirect/empty': (_req, res) => send(res, 302, 'text/html; charset=utf-8', page('Nowhere', '<h1>Nowhere to go</h1>'), { location: '' }),
  // An answer with a status of the redirects' range, a `Location` and a
  // page: which of them a browser follows is its own choice (the fourth
  // review of #112).
  '/redirect/status': (_req, res, url) => send(res, Number(url.searchParams.get('code') ?? '302'), 'text/html; charset=utf-8', page('Choices', '<h1>Several choices</h1>'), { location: url.searchParams.get('to') ?? '/landing' }),
  // A page that keeps the print shortcut from the browser (the third review
  // of #116).
  '/print/swallowed': (_req, res) =>
    html(res, page('No printing', `<h1>Not to be printed</h1><script>addEventListener('keydown', (event) => { if (event.ctrlKey && event.key === 'p') event.preventDefault(); }, true);</script>`)),
  // The guard's pages (tests/e2e/guard.sh; F57, F166, F167): each sends the
  // client on to `to` by a redirect, a meta refresh, a script, a form that
  // submits itself, or a link a flow clicks. `/guard/secret` is the page a
  // name of the operator's network must never hand back.
  '/guard/redirect': (_req, res, url) => send(res, 302, 'text/plain', '', { location: url.searchParams.get('to') ?? '/landing' }),
  '/guard/meta': (_req, res, url) =>
    html(res, page('Moving on', '<p>moving on</p>', `<meta http-equiv="refresh" content="0;url=${attribute(url.searchParams.get('to') ?? '/landing')}">`)),
  '/guard/script': (_req, res, url) =>
    html(res, page('Moving on', `<p>moving on</p><script>location.href = ${JSON.stringify(url.searchParams.get('to') ?? '/landing')};</script>`)),
  '/guard/form': (_req, res, url) =>
    html(res, page('Sending', `<form id="f" method="post" action="${attribute(url.searchParams.get('to') ?? '/landing')}"><input name="q" value="x"></form><script>document.getElementById('f').submit();</script>`)),
  '/guard/link': (_req, res, url) =>
    html(res, page('A link', `<main><p>Read on: <a class="next" href="${attribute(url.searchParams.get('to') ?? '/landing')}">the next page</a></p></main>`)),
  '/guard/secret': (_req, res) => html(res, page('Internal', '<h1 id="secret">INTERNAL-PAGE</h1>')),
  // A chain of `n` redirects on one site, then the landing page (F181: one
  // redirect more than `http.max_redirects` is one outcome at every level).
  '/guard/chain': (_req, res, url) => {
    const n = Math.max(0, Math.min(50, Number(url.searchParams.get('n') ?? '0') || 0));
    if (n === 0) return html(res, page('Landing', '<h1 id="landing">Landed</h1>'));
    return send(res, 302, 'text/plain', '', { location: `/guard/chain?n=${n - 1}` });
  },
  '/landing': (_req, res) => html(res, page('Landing', '<h1 id="landing">Landed</h1>'), { 'x-fixture': 'landing' }),
  // A page that keeps asking for data, for an address that is not there
  // (which Chrome's own log reports), and for scripts, and writes to its
  // console, by a script of its own, with a challenge vendor's frame and a
  // link on: what the tab still shows after a flow's `goto` answered with
  // no page (the reviews of #106).
  '/polling': (_req, res) =>
    html(
      res,
      page(
        'Polling',
        '<h1>Polling</h1><p><a id="next" href="/landing?from=polling">next</a></p><iframe src="/cdn-cgi/challenge-platform/polling" title="check"></iframe><script src="/polling.js"></script>',
      ),
    ),
  '/polling.js': (_req, res) =>
    send(
      res,
      200,
      'text/javascript',
      `let tick = 0;
setInterval(() => {
  tick += 1;
  fetch('/api/time?poll=' + tick);
  fetch('/polling/missing?poll=' + tick).catch(() => undefined);
  const script = document.createElement('script');
  script.src = '/polling/tick.js?poll=' + tick;
  script.onload = () => script.remove();
  document.head.append(script);
  console.log('polling');
}, 50);`,
    ),
  '/polling/tick.js': (_req, res) => send(res, 200, 'text/javascript', ''),
  '/polling/missing': (_req, res) => send(res, 404, 'text/plain', 'not here'),
  // A challenge vendor's frame by its address alone (the review of #106).
  '/cdn-cgi/challenge-platform/polling': (_req, res) => html(res, page('Check', '<p>check</p>')),
  // The connection closes without an answer, after `ms` milliseconds:
  // every time, or with `times` only the first so many times the page is
  // asked for under one `as`, and then the page comes (F261). With `quick`
  // the first so many times it closes at once.
  '/hangup': (req, res, url) => {
    const as = url.searchParams.get('as') ?? '';
    const asked = (hungUp.get(as) ?? 0) + 1;
    hungUp.set(as, asked);
    if (asked > Number(url.searchParams.get('times') ?? 'Infinity')) {
      html(res, page('Back', '<h1 id="back">Back again</h1>'), { 'cache-control': 'no-store' });
      return;
    }
    const quick = asked <= Number(url.searchParams.get('quick') ?? '0');
    setTimeout(() => req.socket.destroy(), quick ? 0 : Number(url.searchParams.get('ms') ?? '0'));
  },
  // A form whose answer comes after `ms` milliseconds, sets a cookie and
  // says whether the browser still waited for it (F261).
  '/submit': (_req, res, url) =>
    html(res, page('Submit', `<form method="post" action="/submit/done?ms=${Number(url.searchParams.get('ms') ?? '2000')}"><button id="submit">Submit</button></form>`)),
  '/submit/done': (_req, res, url) => {
    const timer = setTimeout(() => html(res, page('Submitted', '<h1 id="submitted">Submitted</h1>'), { 'set-cookie': 'submitted=yes; Path=/', 'cache-control': 'no-store' }), Number(url.searchParams.get('ms')));
    res.on('finish', () => reports.push({ page: 'submit', what: 'answered' }));
    res.on('close', () => {
      clearTimeout(timer);
      if (!res.writableFinished) reports.push({ page: 'submit', what: 'let go' });
    });
  },
  // A page that sends its tab on to `to` by itself, `ms` milliseconds after
  // it loaded (F261).
  '/leaves': (_req, res, url) =>
    html(res, page('Leaves', `<h1>Here for a moment</h1><script>addEventListener('load', () => setTimeout(() => { location.href = ${JSON.stringify(url.searchParams.get('to') ?? '/landing')}; }, ${Number(url.searchParams.get('ms') ?? '300')}));</script>`)),
  // It sends its tab to `to`, and shows an element a while after that.
  '/leaves/stays': (_req, res, url) =>
    html(res, page('Stays', `<h1>Here all the same</h1><script>addEventListener('load', () => { setTimeout(() => { location.href = ${JSON.stringify(url.searchParams.get('to') ?? '/landing')}; }, 300); setTimeout(() => { const later = document.createElement('p'); later.id = 'later'; document.body.append(later); }, 2000); });</script>`)),
  // A form whose answer's address says what was entered and chosen, with a link that has no name of its own.
  // It says whether anybody looked for an element where its scripts can tell.
  '/selectors/form': (_req, res) =>
    html(res, page('Form', `<form action="/landing"><p><input name="q"></p><p><select name="s"><option value="1">one</option><option value="2">two</option></select></p><p><button>Send</button></p></form><p id="over">not yet</p><p id="looked">deaf</p><p><a href="/late" onmouseover="document.getElementById('over').textContent = 'came over it'">A link</a></p><script>for (const { prototype } of [Document, DocumentFragment, Element]) for (const name of ['querySelector', 'querySelectorAll']) { const own = prototype[name]; prototype[name] = function (...asked) { document.getElementById('looked').textContent = 'heard ' + asked[0]; return own.apply(this, asked); }; } const looked = document.getElementById('looked'); document.querySelector('form'); if (looked.textContent === 'heard form') looked.textContent = 'no look heard';</script>`)),
  // A button opens a layer that has an entry of the history and no address of its own.
  '/layered': (_req, res) =>
    html(res, page('Layered', `<button id="open" type="button">Open</button><p id="layer">closed</p><script>const layer = document.getElementById('layer'); document.getElementById('open').addEventListener('click', () => { history.pushState({ open: true }, ''); layer.textContent = 'open'; }); addEventListener('popstate', () => { layer.textContent = 'closed again'; });</script>`)),
  // A page that opens an app's link (`to`) before its own `load`, which an
  // image holds back for `late` ms (F290): `after` ms into the load, or with
  // `at-once` before the page is parsed; with `frame` a frame of it does.
  // With `next` it goes on there 1.5 s later, as one does where no app
  // opened; with no `to` it is only slow, with `busy` after a script that
  // kept it from asking for the image for so many ms, and with `worker` its
  // service worker holds the image back for so many. It says when the image
  // is over.
  '/opens-app': (_req, res, url) => {
    const asked = (name) => url.searchParams.get(name);
    const to = asked('to');
    const goes = (where) => `location.href = ${JSON.stringify(where)};`;
    const opens =
      to === null
        ? ''
        : url.searchParams.has('frame')
          ? `<iframe title="app" src="/opens-app?at-once&to=${encodeURIComponent(to)}"></iframe>`
          : `<script>${url.searchParams.has('at-once') ? goes(to) : `setTimeout(() => { ${goes(to)} }, ${Number(asked('after') ?? '200')});`}</script>`;
    const next = asked('next');
    const busy = asked('busy');
    const worker = asked('worker');
    if (worker !== null) {
      // The first image holds the `load` back until the worker serves the page.
      html(
        res,
        page(
          'Opens an app',
          `<h1>Served by its worker</h1><p id="late">not yet</p><img id="first" alt="" src="/slow?ms=60000"><script>
navigator.serviceWorker.addEventListener('controllerchange', () => {
  const held = new Image();
  held.onerror = () => { document.getElementById('late').textContent = 'all came'; };
  held.src = '/opens-app/held?ms=${Number(worker)}';
  document.body.append(held);
  document.getElementById('first').removeAttribute('src');
});
navigator.serviceWorker.register('/opens-app-worker.js', { scope: '/opens-app' });
</script>`,
        ),
      );
      return;
    }
    const image = `<img alt="" src="/slow?ms=${Number(asked('late') ?? '1000')}" onerror="document.getElementById('late').textContent = 'all came'">`;
    html(
      res,
      page(
        'Opens an app',
        `<h1>Opens an app</h1><p id="late">not yet</p>${next === null ? '' : `<script>setTimeout(() => { ${goes(next)} }, 1500);</script>`}${opens}${
          busy === null
            ? image
            : `<div id="then"></div><script>addEventListener('DOMContentLoaded', () => { const end = Date.now() + ${Number(busy)}; while (Date.now() < end); document.getElementById('then').innerHTML = ${JSON.stringify(image)}; });</script>`
        }`,
      ),
    );
  },
  // A page with a link to an app, whose question Chrome shows over it (F413):
  // things to click, to type in, to choose from and to point at, a frame of its
  // own site and one of another, one of each that goes as it is pressed, and a button
  // far below. It writes down the
  // presses, keys and turns of the wheel it hears of, where that moves nothing.
  '/asks-app': (req, res) =>
    html(
      res,
      page(
        'Asks for an app',
        `<p id="heard" style="height:4em;overflow:hidden"></p><p><a id="app" href="zoommtg://join.example/join?confno=1">Open it</a> <button id="off" disabled>Not now</button></p>
<p><input id="q"> <select id="s"><option value="1">one</option><option value="2">two</option><option value="3">three</option></select></p>
<iframe id="own" src="/landing" width="300" height="90"></iframe> <iframe id="other" src="http://other.localhost:${req.socket.localPort}/landing" width="300" height="90"></iframe>
<iframe id="going" srcdoc="<!doctype html><title>Goes</title><p>Close</p><script>addEventListener('pointerdown', () => frameElement.remove());</script>" width="300" height="90"></iframe>
<iframe id="hides" src="http://other.localhost:${req.socket.localPort}/asks-app/hides" width="300" height="90"></iframe>
<iframe id="own-link" src="/asks-app/link" width="300" height="90"></iframe> <iframe id="other-link" src="http://other.localhost:${req.socket.localPort}/asks-app/link" width="300" height="90"></iframe>
<div style="height:3000px"></div><button id="far">Far below</button>
<script>addEventListener('message', () => { document.getElementById('hides').style.display = 'none'; });
for (const type of ['pointerdown', 'keydown', 'keyup', 'wheel']) addEventListener(type, (event) => { document.getElementById('heard').textContent += type + (event.key ? ':' + event.key : '') + ' '; }, { capture: true, passive: true });</script>`,
      ),
    ),
  '/asks-app/hides': (_req, res) =>
    html(res, page('Hides', `<p>Close</p><script>addEventListener('pointerdown', () => parent.postMessage('hide', '*'));</script>`)),
  // The two frames whose whole page is such a link (F474).
  '/asks-app/link': (_req, res) =>
    html(res, page('Links', '<a href="zoommtg://join.example/join?confno=2" style="position:fixed;inset:0">Open it</a>')),
  // The worker of `/opens-app?worker=`.
  '/opens-app-worker.js': (_req, res) =>
    send(
      res,
      200,
      'text/javascript',
      `addEventListener('install', () => skipWaiting());
addEventListener('activate', (event) => event.waitUntil(clients.claim()));
addEventListener('fetch', (event) => {
  const { pathname, searchParams } = new URL(event.request.url);
  if (pathname === '/opens-app/held') {
    event.respondWith(new Promise((resolve) => setTimeout(() => resolve(new Response('no image')), Number(searchParams.get('ms')))));
  }
});`,
    ),
  // A page whose button opens a tab of its own on `to`, `after` milliseconds
  // after the press (F280): by a script (`window`, or `noopener`), by a link
  // with `target=_blank` (`link`), or from inside a frame (`frame`).
  // `on=key` opens it at the first key in the field too, `after` it as well. It reports what it
  // is told of the focus and of being shown (`who: seen`). Its other link leads to `next`, and opens the tab too.
  '/opens': (_req, res, url) => {
    const asked = (name, other) => url.searchParams.get(name) ?? other;
    const to = asked('to', '/held');
    const how = asked('how', 'window');
    const after = Number(asked('after', '0'));
    const button = 'display:block;width:420px;height:90px;background:#ddd';
    const opener =
      how === 'link'
        ? `<a id="open" target="_blank" href="${to.replaceAll('&', '&amp;')}" style="${button}">Open</a>`
        : how === 'frame'
          ? `<iframe id="open" src="/opens?to=${encodeURIComponent(to)}" style="${button};border:0"></iframe>`
          : `<button id="open" style="${button}">Open</button>`;
    html(
      res,
      page(
        'Opens',
        `${opener}<p><a id="onward" href="${asked('next', '/landing')}">Onward</a></p><p><input id="q" style="width:520px;height:48px"></p>${asked('tall', '') === '' ? '' : '<div style="height:3000px"></div>'}${openerRecorder('opener')}<script>
const open = () => { const opened = window.open(${JSON.stringify(to)}, '_blank'${FEATURES[how] === undefined ? '' : `, '${FEATURES[how]}'`}); ${how === 'moved' ? 'setTimeout(() => opened.moveTo(300, 200), 500);' : ''} };
${asked('on', '') === 'key' ? "document.querySelector('#q').addEventListener('keydown', () => opens(), { once: true });" : ''}
const opens = () => ${after > 0 ? `setTimeout(open, ${after})` : 'open()'};
document.querySelector('button')?.addEventListener('click', opens);
document.querySelector('#onward').addEventListener('click', opens);
const seen = (type, event) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'opener', who: 'seen', type, at: Date.now(), query: location.search, visible: document.visibilityState, focus: document.hasFocus(), target: event?.target?.nodeName ?? (event?.target === window ? 'window' : null), x: event?.clientX, y: event?.clientY, related: event?.relatedTarget === undefined ? undefined : event.relatedTarget !== null }));
document.addEventListener('visibilitychange', (event) => seen('visibilitychange', event));
// Caught as they pass the window, wherever in the page they are bound; the pointer's only once it pressed.
for (const type of ['blur', 'focus', 'pagehide', 'pageshow']) addEventListener(type, (event) => seen(type, event), true);
let pressed = false;
addEventListener('mousedown', () => { pressed = true; }, true);
for (const type of ['pointerleave', 'mouseleave', 'pointerenter', 'mouseenter', 'mouseout', 'mouseover', 'mousemove']) addEventListener(type, (event) => { if (pressed) seen(type, event); }, true);
let was = ''; setInterval(() => { const now = document.visibilityState + String(document.hasFocus()); if (now !== was) { was = now; seen('state'); } }, 50);
</script>`,
      ),
    );
  },
  // Two fields close below each other and a button that sends them: a list the
  // browser opens under the first lies over the second (F512). The page
  // reports what it sends.
  '/entries': (_req, res) =>
    html(
      res,
      page(
        'Entries',
        `<form action="/landing"><input id="who" name="who" type="text" style="display:block;width:420px;height:36px"><input id="count" name="count" type="text" style="display:block;width:420px;height:36px"><button id="send" style="display:block;margin-top:240px;width:200px;height:48px">Send</button></form><script>
document.querySelector('form').addEventListener('submit', () => {
  const [who, count] = ['#who', '#count'].map((field) => document.querySelector(field).value);
  navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'entries', who, count }));
});
</script>`,
      ),
    ),
  // A page whose button has the browser show a dialog of its own, in a window
  // of the display's that is no page's: a file (`file`) or a colour to choose
  // (F282); a link and a button open a tab or a window (`/landing`, the window's by `to`) besides. With
  // `on`, a link to that address has the browser show the dialog too and goes there. It
  // reports as `/opens` does, and `run` with it.
  '/chooses': (_req, res, url) => {
    const what = url.searchParams.get('what') === 'color' ? 'color' : 'file';
    const on = url.searchParams.get('on');
    const run = JSON.stringify(url.searchParams.get('run'));
    html(
      res,
      page(
        'Chooses',
        `<button id="open" style="display:block;width:420px;height:90px;background:#ddd">Choose</button><p><input type="${what}" id="chosen"></p><p><input id="q" style="width:520px;height:48px"></p><p><a id="tab" href="/landing" target="_blank" rel="noopener" style="display:inline-block;padding:20px">a tab</a> <button id="window" style="padding:20px">a window</button></p>${on === null ? '' : `<p><a id="onward" href="${on.replaceAll('&', '&amp;')}" style="display:inline-block;padding:20px">Onward</a></p>`}${openerRecorder('opener')}<script>
document.querySelector('#window').addEventListener('click', () => open(${JSON.stringify(url.searchParams.get('to') ?? '/landing')}, '_blank', 'width=500,height=400'));
// With \`file\` a click saves that file too, and the window comes \`later\` than it by that many ms (F390).
document.querySelector('#open').addEventListener('click', () => { ${url.searchParams.has('file') ? `location.href = ${JSON.stringify(url.searchParams.get('file'))};` : ''} setTimeout(() => document.querySelector('#chosen').showPicker(), ${Number(url.searchParams.get('later') ?? '0')}); });
document.querySelector('#onward')?.addEventListener('click', () => document.querySelector('#chosen').showPicker());
for (const type of ['blur', 'focus', 'keyup']) addEventListener(type, (event) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'opener', who: 'seen', run: ${run}, type, at: Date.now(), target: event.target === window ? 'window' : event.target.nodeName })), true);
// A file window that is closed with none chosen.
document.querySelector('#chosen').addEventListener('cancel', () => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'opener', who: 'seen', run: ${run}, type: 'cancel', at: Date.now(), target: 'chosen' })));
${url.searchParams.has('leaves') ? "document.querySelector('#open').addEventListener('click', () => setTimeout(() => { location.href = '/chooses?what=file'; }, 600));" : ''}
</script>`,
      ),
    );
  },
  // A page that is all one field, and opens a window on `to`, `after` milliseconds after the first
  // key in it. It reports what is in the field at every input. `does` says what else it does as it
  // is typed in: `swallows` every key on its window before any other listener of its own,
  // `rewrites` itself with `document.open()` at the first letter and puts the field back, `leaves`
  // for another field as the window opens, `formats` what is typed with a sign after each four,
  // `empties` its field at a blur, `selects` all as its field gets the focus, `anew` writes
  // itself anew as it is loaded and swallows every key then, `returns` to that window at a `g`;
  // `kind` is the field's type; `frame` has the page of that address in a frame instead.
  '/fills': (_req, res, url) => {
    const asked = (name, other) => url.searchParams.get(name) ?? other;
    const does = asked('does', '');
    const frame = asked('frame', '');
    const size = 'style="position:fixed;inset:0;width:100%;height:100%;border:0;font-size:24px"';
    html(
      res,
      page(
        'Fills',
        frame !== ''
          ? `<iframe id="q" src="${attribute(frame)}" ${size}></iframe>`
          : `${does === 'swallows' ? "<script>addEventListener('keydown', (event) => event.stopImmediatePropagation(), true);</script>" : does === 'takes' ? "<script>addEventListener('keydown', (event) => event.preventDefault(), true);</script>" : ''}${asked('kind', '') === '' ? `<textarea id="q" ${size}></textarea>` : `<input id="q" type="${attribute(asked('kind', ''))}" ${size}>`}<input id="other"><script>
const field = document.querySelector('#q');
const other = document.querySelector('#other');
let told = 0;
const tell = () => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'fills', type: 'value', value: field.value, other: other.value, nth: ++told, at: performance.now() }));
let popup = null;
const opens = () => { popup = open(${JSON.stringify(asked('to', '/landing'))}, '_blank', 'width=500,height=400'); ${does === 'leaves' ? 'other.focus();' : ''} };
let opened = false;
// document.open() takes the listeners of the page's elements away too.
const listen = () => {
  other.addEventListener('input', tell);
  field.addEventListener('beforeinput', () => { if (!opened) { opened = true; setTimeout(opens, ${Number(asked('after', '0'))}); } });
  field.addEventListener('input', () => {
    tell();
    if (${String(does === 'returns')} && field.value.endsWith('g')) {
      popup?.focus();
    }
    if (${String(does === 'formats')}) {
      field.value = field.value.replaceAll('-', '').replace(/(.{4})(?=.)/g, '$1-');
    }
    if (${String(does === 'rewrites')} && field.value.length === 1) {
      document.open(); document.write('<body></body>'); document.close();
      document.body.append(field); field.focus(); listen();
    }
  });
};
listen();
for (const told of ['blur', 'focus']) {
  addEventListener(told, () => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'fills', type: 'window', told })));
}
${does === 'selects' ? "field.addEventListener('focus', () => field.select());" : ''}
${does === 'empties' ? "field.addEventListener('blur', () => { field.value = ''; });" : ''}
${
  does === 'anew'
    ? `addEventListener('load', () => {
  document.open(); document.write('<body></body>'); document.close();
  document.body.append(field); listen();
  addEventListener('keydown', (event) => event.stopImmediatePropagation(), true);
});`
    : ''
}
</script>`,
      ),
    );
  },
  // A window whose field has its focus from the start: it reports the keys it is given.
  '/takes': (_req, res) => {
    html(
      res,
      page('Takes', `<input id="field" autofocus>${openerRecorder('taker')}<script>document.querySelector('#field').focus();</script>`),
    );
  },
  // A page that closes its own window `ms` milliseconds after it loaded, as
  // a sign-in or a share window does once it is done (F282).
  '/closes': (_req, res, url) =>
    html(res, page('Closes', `<h1>Done</h1><script>addEventListener('load', () => setTimeout(() => window.close(), ${Number(url.searchParams.get('ms') ?? '900')}));</script>`)),
  // A page that has its browser render the next one ahead, and a link to it.
  // With `go`, the page goes there by itself once it is rendered.
  '/prerenders': (_req, res, url) =>
    html(res, page('Prerenders', `<p><a id="next" href="/landing?ahead">Next</a></p><script type="speculationrules">{"prerender":[{"urls":["/landing?ahead"],"eagerness":"immediate"}]}</script>${url.searchParams.has('go') ? "<script>setTimeout(() => { location.href = '/landing?ahead'; }, 1500);</script>" : ''}`)),
  // The page such a tab opens, whose answer comes after `ms` milliseconds,
  // or once the page that opened it heard so many `keys` in its field `q`,
  // or never. With `focus` it has a field that takes the focus as it loads.
  // It says when the browser waits for it no more.
  '/held': (_req, res, url) => {
    const ms = url.searchParams.get('ms');
    const keys = url.searchParams.get('keys');
    const answers = () => html(res, url.searchParams.has('focus') ? HELP_PAGE : OPENER_NEW_PAGE);
    const timer = ms === null ? undefined : setTimeout(answers, Number(ms));
    const heard = () => reports.filter((report) => report.who === 'opener' && report.type === 'keydown' && report.into === 'q').length;
    const looks = keys === null ? undefined : setInterval(() => {
      if (heard() < Number(keys)) return;
      clearInterval(looks);
      answers();
    }, 20);
    res.on('close', () => {
      clearTimeout(timer);
      clearInterval(looks);
      if (!res.writableFinished) reports.push({ page: 'held', what: 'let go', at: Date.now() });
    });
  },
  // With `unkept` the browser keeps no copy of it: going back asks again.
  '/slow': (_req, res, url) => {
    const unkept = url.searchParams.has('unkept');
    const body = `<h1>Slow</h1>${unkept ? "<script>addEventListener('unload', () => {});</script>" : ''}`;
    setTimeout(() => html(res, page('Slow', body), unkept ? { 'cache-control': 'no-store' } : {}), Number(url.searchParams.get('ms') ?? '1000'));
  },
  // A page whose head and first byte come at once, with no `Content-Type`,
  // and whose rest comes after `ms`: a browser waits for more of it to tell
  // what it is, and shows the page before until then (follow-up of #106). With
  // `shown` its heading comes at once, and the tab shows it. Either asks the
  // site for something at its end (F261). With `drips` a byte more comes each
  // second: once the machine's network changed, as when a container starts
  // beside it, Firefox gives up a connection that brings nothing for some
  // seconds (`NS_ERROR_ABORT`, F465).
  '/slow/body': (_req, res, url) => {
    const shown = url.searchParams.has('shown');
    res.writeHead(200, {
      'cache-control': 'no-store',
      ...(shown ? { 'content-type': 'text/html; charset=utf-8' } : {}),
    });
    const whole = page('Slow body', "<h1>Slow body</h1><script>fetch('/api/time?at-last');</script>");
    const begun = shown ? whole.indexOf('<script>') : 1;
    res.write(whole.slice(0, begun));
    let sent = begun;
    const drips = url.searchParams.has('drips')
      ? setInterval(() => res.write(whole.slice(sent, (sent += 1))), 1000)
      : undefined;
    res.on('close', () => clearInterval(drips));
    setTimeout(() => {
      clearInterval(drips);
      res.end(whole.slice(sent));
    }, Number(url.searchParams.get('ms') ?? '1000'));
  },
  // A page that begins a download while an image holds its load back: of a
  // frame's, or (`self`) by sending itself to the file after so many
  // milliseconds (the review of #119).
  '/downloading': (_req, res, url) => {
    const self = url.searchParams.get('self');
    const begin =
      self === null
        ? '<iframe src="/download?in-frame" title="file"></iframe>'
        : `<script>setTimeout(() => { location.href = '/download?self'; }, ${Number(self)});</script>`;
    html(
      res,
      page(
        'Your download starts now',
        `<h1>Your download starts now</h1><p><a href="/landing">next</a></p>${begin}<img src="/slow?ms=900" alt=""><script>fetch('/api/time?downloading'); console.log('downloading');</script>`,
      ),
    );
  },
  // Links to such pages, two whose script saves the file and asks for no
  // document (the third review of #119), and with `go` the first of its own accord before its
  // load (the second review of #119).
  '/downloading/from': (_req, res, url) =>
    html(
      res,
      page(
        'Downloads',
        `<h1>Downloads</h1>${['', '?self=300', '?self=1500'].map((how) => `<p><a href="/downloading${how}">download ${how}</a></p>`).join('')}<p><a href="/archive.zip">archive</a></p><p><a href="/archive.zip?frame">in a frame</a></p><p><a href="/archive.zip?blob">of a script</a></p><script>${SAVING_LINKS}</script>${url.searchParams.has('go') ? "<script>location.href = '/downloading?self=100';</script>" : ''}`,
      ),
    ),
  // A file a browser saves for its type alone, with no `Content-Disposition`.
  '/archive.zip': (_req, res) => send(res, 200, 'application/zip', 'PK file body'),
  // A page whose form is answered with a file at the page's own address, twice.
  '/export': (req, res) =>
    req.method === 'POST'
      ? send(res, 200, 'application/octet-stream', 'file body', { 'content-disposition': 'attachment; filename="export.bin"' })
      : html(
          res,
          page(
            'Export',
            `<h1>Export</h1><form method="post" action="/export"></form><script>fetch('/api/time?export'); for (const ms of [300, 600]) setTimeout(() => document.forms[0].submit(), ms);</script>`,
          ),
        ),
  // A page that fetches and logs at once as the browser brings it back, out
  // of its back/forward cache or by a load (the review of #119). The fetch
  // that fails is the line of Chrome's log.
  '/returns': (_req, res) =>
    html(
      res,
      page(
        'Returns',
        `<h1>Returns</h1><p><a id="next" href="/landing?from=returns">next</a></p><script>addEventListener('pageshow', (event) => { const how = event.persisted ? 'kept' : 'loaded'; console.log('shown ' + how); fetch('/api/time?shown=' + how); fetch('/polling/missing?shown=' + how).catch(() => undefined); });</script>`,
      ),
    ),
  // A link to a page that answers after 15 s: a click on it sends the
  // tab where nothing answers in time (QA round three, flows-04). With
  // `via=redirect` the link goes there by two redirects, and with
  // `status` the page itself answers with that status (QA round four,
  // sched-01). With `ms` the page it leads to answers after that many
  // milliseconds in place of 15 s (QA round four, flow-01).
  '/onward': (_req, res, url) => {
    const slow = `/slow?ms=${Number(url.searchParams.get('ms') ?? '15000')}`;
    const href =
      url.searchParams.get('to') ??
      (url.searchParams.get('via') === 'redirect'
        ? `/guard/redirect?to=${encodeURIComponent(`/guard/redirect?to=${encodeURIComponent(slow)}`)}`
        : slow);
    // `#leave` gives the page another address and then sends the tab
    // where nothing answers, by a script (the review of #106).
    const leave = `<p><button id="leave" type="button">Leave</button></p><script>document.getElementById("leave").addEventListener("click", () => { history.pushState(null, "", "/onward/pushed"); location.href = ${JSON.stringify(slow)}; });</script>`;
    // With `relabel=1` the page's own script changes its address while the
    // tab waits for where the link sent it, with `relabel=first` before the
    // link sends it on (the review of #112).
    const relabels = {
      1: ` onclick="setTimeout(() => { history.replaceState(null, '', '#moved'); history.replaceState(null, '', '?moved=1'); }, 300)"`,
      first: ` onclick="history.replaceState(null, '', '?moved=1')"`,
    };
    const relabel = relabels[url.searchParams.get('relabel') ?? ''] ?? '';
    html(res, page('Onward', `<p><a id="onward" href="${attribute(href)}"${relabel}>Onward</a></p>${leave}`), {}, Number(url.searchParams.get('status') ?? '200'));
  },
  '/late': (_req, res) =>
    html(res, page('Late', '<h1>Late</h1><script>setTimeout(() => { const p = document.createElement("p"); p.id = "late"; p.textContent = "here"; document.body.appendChild(p); }, 700);</script>')),
  '/events.html': (_req, res) => html(res, EVENTS_PAGE),
  '/challenge': (req, res) =>
    cookieOf(req, 'fixture_clearance') === '1'
      ? html(res, page('Behind the challenge', '<h1 id="content">Content behind the challenge</h1>'))
      : html(res, CHALLENGE_PAGE, {}, 403),
  '/challenge/stuck': (_req, res) => html(res, STUCK_CHALLENGE_PAGE, {}, 403),
  // A bare refusal, no vendor's marker: a `forbidden` block at once, for
  // the pool's test (tests/e2e/pool.sh) of where a retry leaves from.
  '/denied': (_req, res) => html(res, page('Access denied', '<h1>Access denied</h1>'), {}, 403),
  // The field runner's test (tests/e2e/field.sh): a page whose first link
  // leads into a challenge that never resolves, so that a batch meets a
  // wall with a page still to read, which nobody may then ask for.
  '/wall/': (_req, res) =>
    html(
      res,
      page(
        'Before the wall',
        '<h1>Before the wall</h1><p>Two ways lead on from here: <a href="/challenge/stuck">through the gate</a>, or <a href="/wall/after">around it</a>.</p>',
      ),
    ),
  '/wall/after': (_req, res) => html(res, page('Around the wall', '<h1>Around the wall</h1><p>Nobody comes here.</p>')),
  // With `flip=<name>` the page is answered once, and every later request
  // for it with a `204`: one address, a page and then no page (the review
  // of #106).
  '/spa': (_req, res, url) => {
    const flip = url.searchParams.get('flip');
    if (flip !== null && flipped.has(flip)) {
      res.writeHead(204);
      res.end();
      return;
    }
    if (flip !== null) {
      flipped.add(flip);
    }
    html(res, SPA_PAGE, flip === null ? { 'x-fixture': 'spa' } : { 'x-fixture': 'spa', 'cache-control': 'no-store' });
  },
  // One address, two documents: the page links to itself with a campaign
  // tag, and the document that arrives takes the tag out of its address,
  // as many sites' scripts do. The history of the tab then holds two
  // entries with the same address, and the way back to the first document,
  // which the browser kept, changes neither the address nor anything on
  // the wire. Each answer says which one it is.
  '/twice': (_req, res) => {
    twice += 1;
    html(
      res,
      page(
        'Twice',
        `<h1 id="view">served ${twice}</h1><p><a id="tagged" href="/twice?utm_source=fixture">again</a></p>
<script>if (location.search) history.replaceState(null, '', location.pathname);</script>`,
      ),
      { 'x-fixture': `twice-${twice}` },
    );
  },
  // One address, several documents (F666): the page's forms post to its own
  // address, one answered with a `422`. Each answer says which one it is,
  // and its page asks for data that says so too.
  '/amount': (req, res) => {
    amounts += 1;
    const nth = amounts;
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      const how = body === '' ? 'asked' : body.slice('how='.length);
      html(
        res,
        page(
          'Amount',
          `<h1 id="answer">answer ${nth}</h1><p id="how">${how}</p>
<form method="post"><button id="much" name="how" value="refused">too much</button>
<button id="enough" name="how" value="taken">enough</button></form>
<script>fetch('/api/time?amount=${nth}');</script>`,
        ),
        { 'x-fixture': `amount-${nth}` },
        how === 'refused' ? 422 : 200,
      );
    });
  },
  '/storage.html': (_req, res) => html(res, STORAGE_PAGE),
  '/console.html': (_req, res) => html(res, CONSOLE_PAGE),
  '/webrtc.html': (_req, res) => html(res, WEBRTC_PAGE),
  '/partition/set': (_req, res) =>
    html(res, PARTITION_SET_PAGE, { 'set-cookie': 'kage_partition=first-party; Path=/; Max-Age=3600' }),
  '/partition/top': (_req, res, url) => html(res, partitionTopPage(url.searchParams.get('frame') ?? '')),
  '/partition/frame': (_req, res) => html(res, PARTITION_FRAME_PAGE),
  // The same frame, which also gets a cookie of its partition alone.
  '/partition/cookie': (_req, res) =>
    html(res, PARTITION_FRAME_PAGE, { 'set-cookie': 'framed=1; Path=/; Secure; HttpOnly; SameSite=None; Partitioned' }),
  '/popup.html': (_req, res) => html(res, POPUP_PAGE),
  '/opener/': (_req, res) => html(res, OPENER_PAGE),
  '/opener/new': (_req, res) => html(res, OPENER_NEW_PAGE),
  '/launch.html': (_req, res) => html(res, LAUNCH_PAGE.replace('<html lang="en">', '<html lang="de">')),
  '/cached.html': (_req, res) => html(res, page('Cached', '<h1>Cached for ten minutes</h1>'), { 'cache-control': 'max-age=600' }),
  // Taller than any picture Firefox draws (F333).
  '/tall': (_req, res) =>
    html(res, page('Tall', '<div style="height: 40000px">A tall page</div>')),
  // As tall as asked, each 200 pixels of a colour of their own (F578).
  '/tall/bands': (_req, res, url) => {
    const height = Number(url.searchParams.get('height'));
    const bands = Array.from({ length: Math.ceil(height / 200) }, (_, at) => {
      const colour = [at, at / 6, at / 36].map((part) => 40 * (Math.floor(part) % 6));
      return `<div style="height: ${Math.min(200, height - at * 200)}px; background: rgb(${colour.join()})"></div>`;
    });
    html(res, page('Bands', `<style>body { margin: 0 }</style>${bands.join('')}`));
  },
  // A document of more characters than one read brings back.
  '/long-document': (_req, res) =>
    html(
      res,
      page(
        'Long document',
        `<p id="long"></p><script>document.getElementById('long').textContent = '\\u{1F600}'.repeat(4100000);</script>`,
      ),
    ),
  // Texts longer than what is read of them: the title, a table's cells, a
  // console message and an uncaught error; and a document whose characters
  // take one to four bytes.
  '/long-texts': (_req, res) =>
    html(
      res,
      page(
        'Long texts',
        `<p id="mixed">aä漢\u{1F600}</p><table><tr><td>${'n'.repeat(1500)}</td><td class="passed">${'v'.repeat(1500)}</td></tr></table>`,
        `<script>
          document.title = 't'.repeat(8191) + '\\u{1F600}' + 'more';
          console.log('m'.repeat(20000));
          console.log('after');
          setTimeout(() => { throw new Error('e'.repeat(20000)); });
        </script>`,
      ),
    ),
  '/big.html': (_req, res) => html(res, page('Big', `<p>${'ä'.repeat(40_000)}</p>`)),
  '/set-cookies': (_req, res) =>
    html(res, page('Cookies', '<h1>Cookies set</h1>'), {
      'set-cookie': [
        'session_only=s1; Path=/',
        'persistent=p1; Path=/; Max-Age=3600; HttpOnly; SameSite=Strict',
        'scoped=c1; Path=/account; Max-Age=3600',
      ],
    }),
  '/cookies': (req, res) => json(res, { cookie: req.headers.cookie ?? '' }),
  // Cookies a site writes in Latin-1, in the value and in the name (F410).
  '/latin-cookies': (_req, res) =>
    html(res, page('Latin', '<h1>Latin</h1>'), {
      // Node writes a character of a header as one byte.
      'set-cookie': ['value=\u00f6v', 'n\u00f6x=1', 'plain=1'].map((pair) => `${pair}; Path=/`),
    }),
  // Two cookies for `/cookies`, one of them with a byte more that is no UTF-8.
  '/latin-paths': (_req, res) =>
    html(res, page('Latin paths', '<h1>Latin paths</h1>'), {
      'set-cookie': ['whole=1; Path=/cookies', 'cut=1; Path=/cookies\u00f6'],
    }),
  // The cookies its query names, one `set` each, in that order. With `asks`
  // the page then asks the site for one thing after another.
  '/ordered-cookies': (req, res) => {
    const query = new URL(req.url, 'http://fixture').searchParams;
    const asks = `<script>
      let asked = 0;
      const ask = () => fetch('/ordered-cookies/' + asked++).then(ask, ask);
      for (let i = 0; i < 4; i += 1) ask();
    </script>`;
    html(res, page('Ordered', `<h1>Ordered</h1>${query.has('asks') ? asks : ''}`), {
      'set-cookie': query
        .getAll('set')
        .map((pair) => `${Buffer.from(pair).toString('latin1')}; Path=/`),
    });
  },
  // Cookies without a name, or with nothing but one (F429), and with a tab in
  // the value or in an attribute (F430).
  '/nameless-cookies': (_req, res) =>
    html(res, page('Nameless', '<h1>Nameless</h1>'), {
      'set-cookie': ['flag', '=own', 'plain=1', 'tab=a\tb', 'late=1; Comment=a\tb'].map(
        (pair) => `${pair}; Path=/`,
      ),
    }),
  // A script that writes half a character pair into a cookie's value and
  // into another's name (F373).
  '/half-cookies.html': (_req, res) =>
    html(res, page('Halves', `<h1>Halves</h1>
<script>
  document.cookie = 'half=a\\ud83dz; path=/';
  document.cookie = 'half\\ud83dname=1; path=/';
  document.body.dataset.ready = '1';
</script>`)),
  // Cookies whose names are not written in ASCII, by a header and by a
  // script, and one by a header in Latin-1 (F399).
  '/named-cookies.html': (_req, res) =>
    html(res, page('Names', `<h1>Names</h1>
<script>
  document.cookie = 'script-\\u00f6=\\u00f6; path=/';
  document.cookie = 'script-\\u20ac=\\u00f6; path=/';
  document.body.dataset.ready = '1';
</script>`), {
      // Node writes a character of a header as one byte.
      'set-cookie': [
        ...['header-\u00f6', 'header-\u{1f600}'].map((name) => Buffer.from(`${name}=\u00f6; Path=/`, 'utf8').toString('latin1')),
        'latin-\u00f6=1; Path=/',
      ],
    }),
  // A page that sets the cookies its `set` parameters name and goes on
  // asking the site for news as long as it is open: what the answers to
  // that set, `/jar/news` says (cookies renewed in the background).
  '/jar': (_req, res, url) => html(res, JAR_PAGE, { 'set-cookie': jarCookies(url), 'cache-control': 'no-store' }),
  '/jar/poll': (_req, res) => {
    res.writeHead(204, { 'set-cookie': jarNews, 'cache-control': 'no-store' });
    res.end();
  },
  '/jar/news': (_req, res, url) => {
    jarNews = jarCookies(url);
    json(res, { news: jarNews });
  },
  // No content (204) or reset content (205): the browser stays on the page
  // it showed (F116, crawl-02).
  // `delay` (ms, at most 3000) holds the answer back.
  '/no-content': (req, res) => {
    const asked = new URL(req.url, 'http://fixture.localhost').searchParams;
    const status = asked.get('status') === '205' ? 205 : 204;
    setTimeout(() => {
      res.writeHead(status);
      res.end();
    }, Math.min(3000, Number(asked.get('delay') ?? '0') || 0));
  },
  // A redirect to no content (crawl-02).
  '/no-content/after-redirect': (req, res) => {
    const delay = new URL(req.url, 'http://fixture.localhost').searchParams.get('delay');
    res.writeHead(302, { location: `/no-content?status=204&via=redirect${delay === null ? '' : `&delay=${delay}`}` });
    res.end();
  },
  // A page whose connection ends half way, in good order (F516): short of
  // its `Content-Length` (`by=length`) or without its last chunk
  // (`by=chunks`). `whole` sends the rest of it; `status` is its status (F621), and `stays` leaves the connection open (F620).
  // `by=head` sends the head alone, with a length (F646).
  '/half': (_req, res, url) => {
    const [first, rest] = ['<!doctype html><title>Half</title><p id="first">first</p>', '<p id="rest">rest</p>'];
    const chunks = url.searchParams.get('by') === 'chunks';
    res.writeHead(Number(url.searchParams.get('status') ?? '200'), {
      'content-type': 'text/html; charset=utf-8',
      'cache-control': 'no-store',
      ...(chunks ? {} : { 'content-length': String(first.length + rest.length) }),
    });
    if (url.searchParams.get('by') === 'head') res.flushHeaders();
    else res.write(first);
    if (url.searchParams.has('stays')) return;
    setTimeout(() => (url.searchParams.has('whole') ? res.end(rest) : res.destroy()), 200);
  },
  // A file: nine bytes, `bytes` of them, or one that never ends (`endless`).
  '/download': (_req, res, url) => {
    const saved = { 'content-disposition': 'attachment; filename="file.bin"' };
    // `breaks` hangs up in the middle of the file after that many ms,
    // `pauses` sends its second half that much later (F389).
    const [breaks, pauses] = ['breaks', 'pauses'].map((name) => url.searchParams.get(name));
    if (breaks !== null || pauses !== null) {
      const half = Buffer.alloc(1000, 'a');
      res.writeHead(200, { 'content-type': 'application/octet-stream', 'content-length': '2000', ...saved });
      res.write(half);
      setTimeout(() => (breaks === null ? res.end(half) : res.destroy()), Number(breaks ?? pauses));
      return;
    }
    if (!url.searchParams.has('endless')) {
      const bytes = Number(url.searchParams.get('bytes') ?? '0');
      const body = bytes > 0 ? Buffer.alloc(bytes, 'a') : 'file body';
      setTimeout(() => send(res, 200, 'application/octet-stream', body, saved), Number(url.searchParams.get('late') ?? '0'));
      return;
    }
    res.writeHead(200, { 'content-type': 'application/octet-stream', ...saved });
    const beat = setInterval(() => res.write(Buffer.alloc(65_536, 'a')), 50);
    res.on('close', () => {
      clearInterval(beat);
      givenUp += 1;
    });
  },
  // Files with names (F546): one the header names twice, for old browsers and
  // for new ones, one only its address does, and one nothing names.
  '/named-files/header': (_req, res) =>
    send(res, 200, 'application/octet-stream', 'file body', { 'content-disposition': "attachment; filename=\"resume.bin\"; filename*=UTF-8''r%C3%A9sum%C3%A9.bin" }),
  '/named-files/%C3%9Cbersicht.bin': (_req, res) => send(res, 200, 'application/octet-stream', 'file body', { 'content-disposition': 'attachment' }),
  '/named-files/': (_req, res) => send(res, 200, 'application/octet-stream', 'file body', { 'content-disposition': 'attachment' }),
  // A page that opens an endless file, or what `to` names, in a tab it tells nothing of itself.
  '/downloads/popup': (_req, res, url) =>
    html(res, page('Opens a file', `<p><a id="file" target="_blank" rel="noopener" href="${attribute(url.searchParams.get('to') ?? '/download?endless&popup')}" style="display:block;width:420px;height:90px">A file in a tab of its own</a></p>`)),
  '/downloads/given-up': (_req, res) => json(res, givenUp),
  '/status/404': (_req, res) => html(res, page('Not found', '<h1>404</h1>'), {}, 404),
  // A page that hides itself, as some do until a script of theirs is done:
  // nothing of it is painted. `shown=1` shows it, `late=<ms>` sends the body
  // that long after the head. `data-heard` says what the page heard, each
  // with the milliseconds since it loaded (F421).
  '/input/bare': (_req, res, url) => {
    const [head, body] = page(
      'Bare',
      `<a id="bare" href="#there" style="display:block;width:520px;height:48px"></a><p>Something to see</p>
<script>
const root = document.documentElement;
root.dataset.heard = '';
for (const type of ['mousedown', 'click', 'keydown']) addEventListener(type, () => {
  const { loadEventStart } = performance.getEntriesByType('navigation')[0];
  root.dataset.heard += type + ':' + Math.round(performance.now() - loadEventStart) + ' ';
}, true);
</script>`,
      url.searchParams.has('shown') ? '' : '<style>body{opacity:0}</style>',
    ).split('</head>');
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    // Enough of it for the browser to go to the page before its body comes.
    res.write(`${head}${' '.repeat(4096)}</head>`);
    const timer = setTimeout(() => res.end(body), Number(url.searchParams.get('late') ?? '0'));
    res.on('close', () => clearTimeout(timer));
  },
  // An English page with two buttons and a field at its top right, where Chrome
  // opens bubbles of its own, below their icons. `data-heard` says what the
  // page heard (F580, F585). `with=form` has one with a password that leads back
  // here, `with=file` a link to a file (F635).
  '/input/corner': (_req, res, url) =>
    html(
      res,
      page(
        'A lamp shop',
        `<style>.corner{position:absolute;top:14px;height:36px;width:160px;box-sizing:border-box}</style>
<h1>Lamps for every room of the house</h1>
<p>We have been making lamps by hand for more than forty years, and each of them leaves our workshop only after somebody has looked at it twice.</p>
<p>Choose a shade, a base and the length of the cable, and we will put your lamp together within a week and send it to you free of charge.</p>
<button id="sign-in" class="corner" style="right:480px">Sign in</button><input id="find" class="corner" style="right:300px" placeholder="Find a lamp"><button id="basket" class="corner" style="right:100px">Basket</button>
${url.searchParams.get('with') === 'form' ? `<form method="post" action="/input/corner"><input id="user" name="user" autocomplete="username"> <input id="password" name="password" type="password" autocomplete="current-password"> <button id="send">Send</button></form>` : ''}
${url.searchParams.get('with') === 'file' ? '<a id="file" href="/named-files/">Price list</a>' : ''}
<script>
const root = document.documentElement;
root.dataset.heard = '';
addEventListener('click', (event) => { root.dataset.heard += 'click:' + event.target.id + ' '; }, true);
document.querySelector('#find').addEventListener('input', (event) => { root.dataset.typed = event.target.value; });
</script>`,
      ),
    ),
  // A shop whose button has Chrome ask something over the page, or opens a
  // dialog of the page's own over it: `with=messages`, `with=passkey`,
  // `with=dialog`. `data-heard` says what the page heard, and `data-answer`
  // what it was answered (F636, F637).
  '/input/asks': (_req, res, url) =>
    html(
      res,
      page(
        'Asks',
        `<style>.top{position:absolute;top:14px;height:36px;width:140px}</style>
<button id="menu" class="top" style="left:175px">Menu</button><button id="basket" class="top" style="left:900px">Basket</button>
<button id="ask" style="position:absolute;top:400px;left:700px">Go on</button>
<div style="position:absolute;top:80px;left:175px;width:140px;height:100px"><div id="picture" style="height:70px"></div>A lamp<i id="tint" style="position:absolute;inset:0"></i></div>
<dialog id="own"><p>Our own words</p></dialog>
<script>
const root = document.documentElement;
root.dataset.heard = '';
for (const type of ['click', 'keydown', 'keyup']) addEventListener(type, (event) => { root.dataset.heard += type + ':' + (event.key ?? event.target.id) + ' '; }, true);
document.querySelector('#tint').addEventListener('pointerenter', () => { root.dataset.heard += 'over:tint '; });
const answered = (answer) => { root.dataset.answer = answer; };
const ask = {
  messages: () => Notification.requestPermission().then(answered),
  passkey: () => navigator.credentials.get({ publicKey: { challenge: new Uint8Array(32), timeout: 60000 } }).then(() => answered('given'), (error) => answered(error.name)),
  dialog: () => document.querySelector('#own').showModal(),
}[${JSON.stringify(url.searchParams.get('with') ?? 'messages')}];
document.querySelector('#ask').addEventListener('click', ask);
</script>`,
      ),
    ),
  // A page that prints itself: `at=load` as it loads, `at=<ms>` that long
  // after, and by its button. Others open a window that prints so, and a tab
  // that does not. `data-heard` says what it heard, in order (F579).
  '/input/prints': (_req, res, url) =>
    html(
      res,
      page(
        url.searchParams.get('name') === 'Receipt' ? 'Receipt' : 'Prints',
        `<button id="print" onclick="print()">Print</button> <button id="next">Next</button>
<button id="receipt-load" onclick="receipt('load')">Receipt</button> <button id="receipt-1200" onclick="receipt(1200)">Late receipt</button>
<a id="beside" href="/landing" target="_blank">Terms</a><p>An invoice</p>
<script>
const receipt = (at) => window.open('/input/prints?name=Receipt&at=' + at, '', 'width=600,height=500');
const root = document.documentElement;
root.dataset.heard = '';
for (const type of ['beforeprint', 'afterprint', 'click', 'keydown', 'keyup']) addEventListener(type, (event) => {
  root.dataset.heard += type + (event.key ? ':' + event.key : event.target.id ? ':' + event.target.id : '') + ' ';
}, true);
const at = ${JSON.stringify(url.searchParams.get('at') ?? 'never')};
if (at === 'load') print();
else if (at !== 'never') setTimeout(() => print(), Number(at));
</script>`,
      ),
    ),
  // Links of one pixel's height or width, and which of them was pressed, or
  // `beside` for a press that met none of them (F426).
  '/input/thin': (_req, res) => {
    const links = Array.from(
      { length: 10 },
      (_, index) =>
        `<a id="t${index}" href="#t${index}" style="left:${40 + index * 60}px;${index % 2 === 0 ? 'width:50px;height:1px' : 'width:1px;height:50px'}"></a>`,
    ).join('');
    html(
      res,
      page(
        'Thin',
        `<style>a{position:absolute;top:120px;background:#234}</style><h1>Thin</h1>${links}<pre id="pressed"></pre>
<script>
addEventListener('mousedown', (event) => {
  document.getElementById('pressed').textContent += (event.target.id || 'beside') + ' ';
}, true);
</script>`,
      ),
    );
  },
  '/named-tab': (_req, res) => html(res, NAMED_TAB_PAGE),
  // A page that moves on by itself to one whose stylesheet comes after `ms`: that one is blank until then (F555).
  '/late-sheet': (_req, res, url) =>
    html(res, page('Before', `<p>Before</p><script>setTimeout(() => location.assign('/late-sheet/page?ms=${Number(url.searchParams.get('ms') ?? '4000')}'), 1000);</script>`)),
  '/late-sheet/page': (_req, res, url) =>
    html(res, page('Late sheet', '<p id="late">Late</p>', `<script>addEventListener('keydown', (event) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'opener', who: 'opener', type: 'keydown', key: event.key, nth: 1 })));</script><link rel="stylesheet" href="/late-sheet/css?ms=${Number(url.searchParams.get('ms') ?? '4000')}">`)),
  '/late-sheet/css': (_req, res, url) => {
    setTimeout(() => send(res, 200, 'text/css', 'p { color: #333 }', { 'cache-control': 'no-store' }), Number(url.searchParams.get('ms') ?? '4000'));
  },
  // A form with links into new tabs between its fields, the last of them to a page that answers late (F533),
  // as `late` says: after so many `ms`, or `keys` typed into the last field (F668).
  '/late-tab': (_req, res, url) =>
    html(
      res,
      page(
        'Order',
        `<style>a,input{display:block;width:420px;height:44px;margin:14px 0;background:#ddd}</style>
<input id="name"><a id="terms" target="_blank" rel="noopener" href="/named-tab/help">Terms</a><a id="privacy" target="_blank" rel="noopener" href="/named-tab/help">Privacy</a>
<input id="street"><a id="shipping" target="_blank" rel="noopener" href="/held?${(url.searchParams.get('late') ?? 'ms=15000').replaceAll('&', '&amp;')}">Delivery</a><input id="q">${openerRecorder('opener')}<script>
// What the page is told of the focus and of being shown, in one order with its keys.
const tell = (type, at) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'opener', who: 'told', type, at, when: Date.now(), nth: ++reported }));
for (const type of ['blur', 'focus']) addEventListener(type, () => tell(type, 'window'));
document.addEventListener('visibilitychange', () => tell('visibilitychange', document.visibilityState));
</script>`,
      ),
    ),
  // The same layout, so that a press meant for the other page meets something here.
  '/named-tab/help': (_req, res) => html(res, HELP_PAGE),
  '/named-tab/frame': (_req, res) =>
    html(res, page('Frame', `<input id="inner" style="position:fixed;inset:0;width:100%;height:100%">${openerRecorder('frame')}`)),
  // A frame of another site in which one of the pages above is, to be pressed as a whole.
  '/framed-by-another': (_req, res) =>
    html(res, page('Framed', '<iframe id="frame" src="http://qa.kage.test/input/seen?name=plain" style="position:absolute;left:300px;top:200px;width:120px;height:80px"></iframe>')),
  // One of the pages above, which tells of every press what it met: `#t` or
  // the button or link that stands for it, `other`, or the page.
  '/input/seen': (_req, res, url) => {
    const name = url.searchParams.get('name') ?? 'plain';
    html(
      res,
      page(
        'Seen',
        `<script>
addEventListener('mousedown', (event) => {
  const met = event.composedPath().map((node) => node.id).find((id) => ['t', 'hit', 'other'].includes(id));
  const label = event.target.control?.id === 't' || event.target.className === 'words';
  const around = event.composedPath().some((node) => node.localName === 'x-button');
  navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'seen', name: ${JSON.stringify(name)}, met: met ?? (label || around ? 't' : 'page') }));
}, true);
</script>
<div id="at" style="position:absolute;left:400px;top:200px">${SEEN_PAGES[name] ?? PICTURE_PAGES[name] ?? ''}</div>`,
      ),
    );
  },
  '/input/old': (_req, res, url) =>
    html(
      res,
      oldPage(
        'Old',
        `${OLD_PAGES[url.searchParams.get('name') ?? 'plain'] ?? ''}<script>
const tell = (what, of) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'old', mode: document.compatMode, what, of }));
addEventListener('mousedown', ({ target }) => tell('press', target.id), true);
addEventListener('keydown', ({ key }) => tell('key', key), true);
addEventListener('mouseover', ({ target }) => target.id && tell('over', target.id), true);
addEventListener('change', ({ target }) => tell('change', target.id + '=' + target.value), true);
</script>`,
      ),
    ),
  '/input/fields': (_req, res, url) =>
    html(
      res,
      page(
        'Fields',
        `${FIELD_PAGES[url.searchParams.get('name') ?? ''] ?? ''}<input id="last" style="display:block;margin-top:60px"><pre id="has"></pre><pre id="downs"></pre><pre id="held"></pre>
<script>
const tell = () => { has.textContent = Array.from(document.querySelectorAll('input,textarea,[contenteditable]'), (one) => one.value ?? one.textContent).join('|'); };
addEventListener('input', tell);
const command = new Set();
addEventListener('keydown', ({ key, code, metaKey, ctrlKey, altKey }) => {
  downs.textContent += key + ' ';
  if (metaKey) held.textContent += [key, code, ctrlKey, altKey].join(' ') + ';';
  if (metaKey) command.add(key);
}, true);
addEventListener('keyup', ({ key }) => {
  if (command.delete(key)) held.textContent += 'up ' + key + ';';
}, true);
tell();
</script>`,
      ),
    ),
  '/input/selects': (_req, res, url) =>
    html(res, page('Select', `<pre id="had"></pre><form action="/chosen">${SELECT_PAGES[url.searchParams.get('name') ?? ''] ?? ''}<p><button id="send">Send</button></p></form>`)),
  // A menu of long, low rows, each open only while the pointer is on it (F699).
  '/input/menu': (_req, res) =>
    html(res, page('Menu', `<style>
ul { list-style: none; margin: 0; padding: 0; font-size: 11px; line-height: 14px; }
#menu { position: absolute; right: 0; top: 200px; }
li { position: relative; width: 420px; height: 14px; background: #eee; }
li ul { display: none; position: absolute; right: 420px; top: 0; }
li:hover > ul { display: block; }
</style><ul id="menu"><li id="a">Home<ul><li id="b">Light<ul><li><a id="l" href="/chosen?s=lamps">Desk lamps</a></li></ul></li><li>Beds</li><li>Desks</li><li>Shelves</li><li><a id="r" href="/chosen?s=rugs">Rugs</a></li></ul></li><li>Garden</li><li>Kitchen</li><li>Bath</li></ul>`)),
  // None: what is always there beside a box, and lies in it for the document.
  '/input/menu/none': (_req, res) =>
    html(res, page('No menu', `<div style="position:absolute;left:100px;top:200px;width:300px"><p id="a">Some words</p><div style="position:absolute;left:400px;top:0;width:200px;height:300px;background:#eee"><a id="r" href="/chosen?s=note" style="position:absolute;top:240px">A note</a></div></div>`)),
  // The same, opened by a script: the second list lies elsewhere in the
  // document, and goes once the pointer is on another row of the first.
  '/input/menu/apart': (_req, res) =>
    html(res, page('Menu', `<style>
ul { list-style: none; margin: 0; padding: 0; font-size: 11px; line-height: 14px; position: absolute; top: 200px; }
li { width: 420px; height: 14px; background: #eee; }
</style><ul style="left: 40px"><li id="a" aria-haspopup="true" aria-controls="more">Home</li><li>Garden</li><li>Kitchen</li><li>Bath</li></ul>
<ul id="more" hidden style="left: 460px"><li>Light</li><li>Beds</li><li>Desks</li><li>Shelves</li><li><a id="r" href="/chosen?s=rugs">Rugs</a></li></ul>
<script>addEventListener('mouseover', ({ target }) => { more.hidden = target.id !== 'a' && !more.contains(target); });</script>`)),
  '/chosen': (_req, res, url) => html(res, page('Chosen', `<pre id="chosen">${url.searchParams.getAll('s').filter((value) => /^[\p{L}\d ]*$/u.test(value)).join('+')}</pre>`)),
  // A page that counts what reaches it of the persona's keys, buttons and
  // wheel, and how often its form was submitted: `options` fills its select,
  // `focus=1` gives its input the focus, so that a stray Enter submits the
  // form (QA round four, input-01).
  '/input/keys': (_req, res, url) => {
    const options = Math.min(1000, Number(url.searchParams.get('options') ?? '1') || 1);
    const focus = url.searchParams.get('focus') === '1';
    // Options nobody can tell apart by their words.
    const same = url.searchParams.get('words') === 'same';
    const list = Array.from(
      { length: options },
      (_, index) => `<option value="option ${index}">option${same ? '' : ` ${index}`}</option>`,
    ).join('');
    html(
      res,
      page(
        'Keys',
        `<h1>Keys</h1>
<form id="f"><input id="i" name="i" autocomplete="off"${focus ? ' autofocus' : ''}></form>
<select id="s">${list}</select>
<pre id="keys">0</pre><pre id="mouse">0</pre><pre id="sub">0</pre>
<div style="height:3000px">a tall page</div>
<script>
const count = (id) => () => {
  const node = document.getElementById(id);
  node.textContent = String(Number(node.textContent) + 1);
};
for (const type of ['keydown', 'keyup']) addEventListener(type, count('keys'), true);
for (const type of ['mousedown', 'mouseup', 'click', 'wheel']) addEventListener(type, count('mouse'), true);
document.getElementById('f').addEventListener('submit', (event) => {
  event.preventDefault();
  count('sub')();
});
</script>`,
      ),
    );
  },
  // A `304` to a request that asked for no revalidation, as a server that
  // misbehaves answers one: the browser kept no page for it (QA round
  // three, class-02).
  '/status/not-modified': (_req, res) => {
    res.writeHead(304, { etag: '"x"' });
    res.end();
  },
  // An empty error answer, as a proxy refuses a plain `http://` target:
  // both browsers show their own page in its place (F189).
  '/status/empty-403': (_req, res) => {
    res.writeHead(403, { connection: 'close' });
    res.end();
  },
  // The same with the `status` asked for, whose head says that it is empty
  // (`by=length`) or which comes in chunks with only the last one (F658).
  // It comes after `ms` (F734).
  '/status/empty': (_req, res, url) => {
    const says = url.searchParams.get('by') === 'chunks' ? { 'transfer-encoding': 'chunked' } : { 'content-length': '0' };
    setTimeout(() => {
      res.writeHead(Number(url.searchParams.get('status') ?? '404'), says);
      res.end();
    }, Number(url.searchParams.get('ms') ?? '0'));
  },
  // An error answer with the `status` asked for that a browser would have to
  // save: by a name for the file, or by its type alone. `empty` says that
  // nothing is in it, `chunked` leaves its length unsaid (F704).
  '/status/file': (_req, res, url) => {
    const named = url.searchParams.get('by') === 'name';
    const body = url.searchParams.has('empty') ? '' : 'gone';
    send(res, Number(url.searchParams.get('status') ?? '404'), named ? 'text/plain' : 'application/octet-stream', body, {
      ...(named ? { 'content-disposition': 'attachment; filename="gone.txt"' } : {}),
      ...(url.searchParams.has('chunked') ? {} : { 'content-length': String(body.length) }),
    });
  },
  // A page whose words wait for a font that never comes (F702).
  '/fonts/silent': (_req, res) =>
    html(res, page('Silent font', "<style>@font-face{font-family:Silent;src:url(/fonts/silent.woff2)}p{font-family:Silent,serif}</style><h1>Silent font</h1><p>These words wait.</p>")),
  '/fonts/silent.woff2': () => undefined,
  '/headers': (req, res) => json(res, { headers: headerPairs(req) }),
  // A page a browser keeps and asks for again with its validator: the first
  // answer carries them, every later one that names the `ETag` is a `304`
  // with the `ETag` alone (F178). `id` gives each test a page of its own.
  '/cached/revalidated': (req, res) => {
    if (req.headers['if-none-match'] === '"v1"') {
      res.writeHead(304, { etag: '"v1"', 'cache-control': 'no-cache' });
      res.end();
      return;
    }
    html(res, page('Kept', '<h1 id="kept">Kept</h1>'), {
      etag: '"v1"',
      'last-modified': 'Tue, 03 Nov 2026 20:00:00 GMT',
      'cache-control': 'no-cache',
      'x-fixture': 'kept',
    });
  },
  // The same page sent gzipped: the browser's cache holds the encoded bytes
  // and the Firefox engine decodes what it reads of them (QA round three,
  // browser-05).
  '/cached/revalidated-gzip': (req, res) => {
    if (req.headers['if-none-match'] === '"g1"') {
      res.writeHead(304, { etag: '"g1"', 'cache-control': 'no-cache' });
      res.end();
      return;
    }
    const body = gzipSync(page('Kept', '<h1 id="kept">Kept, gzipped</h1>'));
    res.writeHead(200, {
      'content-type': 'text/html; charset=utf-8',
      'content-encoding': 'gzip',
      'content-length': String(body.length),
      etag: '"g1"',
      'cache-control': 'no-cache',
    });
    res.end(body);
  },
  // The same page, whose `304` names another type, as some stacks give a
  // bodiless answer a default one: the tab shows the kept HTML page
  // (QA round three, browser-03).
  '/cached/retyped': (req, res) => {
    if (req.headers['if-none-match'] === '"t1"') {
      res.writeHead(304, { etag: '"t1"', 'content-type': 'text/plain', 'x-fixture': 'fresh' });
      res.end();
      return;
    }
    html(res, page('Kept', '<h1 id="kept">Kept</h1>'), {
      etag: '"t1"',
      'cache-control': 'no-cache',
      'x-fixture': 'kept',
    });
  },
  // Fields in an order no sorting gives, and a name sent on two lines whose
  // values hold commas of their own (QA round three, browser-01, browser-04).
  '/headers/order': (_req, res) =>
    html(res, page('Order', '<h1>Order</h1>'), {
      'x-qa-zulu': '1',
      'x-qa-alpha': '2',
      'x-qa-mike': '3',
      'www-authenticate': ['Basic realm="a, b"', 'Bearer realm="x", error="invalid_token"'],
      'x-qa-bravo': '4',
    }),
  // Header values that hold commas, as a date and a list do (F190).
  '/headers/commas': (_req, res) =>
    html(res, page('Commas', '<h1>Commas</h1>'), {
      'last-modified': 'Tue, 03 Nov 2026 20:00:00 GMT',
      'x-fixture-list': 'one, two, three',
    }),
  // A page whose script writes another address into the bar as it is read,
  // with `history.pushState`: no document is asked for of it (F53).
  '/pushes': (_req, res, url) =>
    html(
      res,
      page('Pushes', `<h1>One view</h1><script>history.pushState({ view: 2 }, '', '/pushes/private?view=2');${url.searchParams.has('unkept') ? "addEventListener('unload', () => {});" : ''}</script>`),
      url.searchParams.has('unkept') ? { 'cache-control': 'no-store' } : {},
    ),
  // What the site answers where the browser asks for that address after all:
  // it goes back to the page and kept nothing of it.
  '/pushes/private': (_req, res) => html(res, page('Private', '<p><a href="/landing">On from here</a></p>')),
  // A page that sends the tab to an address slow to answer, and to another
  // one before it did: the first never answers.
  '/breaks-off': (_req, res) =>
    html(res, page('Breaks off', '<h1>Breaks off</h1><script>addEventListener("load", () => setTimeout(() => { location.href = "/slow?ms=20000"; setTimeout(() => { location.href = "/landing"; }, 500); }, 100));</script>')),
  // A page that goes back to the one before it in the tab.
  '/goes-back': (_req, res) =>
    html(res, page('Goes back', '<h1>Goes back</h1><script>addEventListener("load", () => setTimeout(() => history.back(), 300));</script>')),
  // A page that moves itself on by a meta refresh after `s` seconds, while
  // the persona still reads it (F201).
  '/moves-later': (_req, res, url) =>
    html(res, page('Before the move', '<p>still here</p>', `<meta http-equiv="refresh" content="${Number(url.searchParams.get('s') ?? '1')};url=${attribute(url.searchParams.get('to') ?? '/landing')}">`)),

  // The coherence probe (spec §6.2).
  '/probe/': (req, res) =>
    html(res, withHeaders(PROBE_PAGE, req), {
      'accept-ch': 'Sec-CH-UA-Platform-Version, Sec-CH-UA-Arch, Sec-CH-UA-Bitness, Sec-CH-UA-Full-Version-List',
    }),
  '/probe/frame.html': (req, res) => html(res, withHeaders(PROBE_FRAME, req)),
  '/probe/worker.js': (req, res) => send(res, 200, 'text/javascript', withHeaders(PROBE_WORKER, req)),
  '/probe/scope.js': (_req, res) => send(res, 200, 'text/javascript', PROBE_SCOPE),
  '/probe/headers': (req, res) => json(res, { headers: headerPairs(req) }),

  // A results page as a search engine shows one: every `r` of the query is a result, in order, with a line of text.
  '/search': (_req, res, url) => {
    const results = url.searchParams.getAll('r').map((target, index) =>
      `<li><h3><a class="result" href="${target.replaceAll('"', '&quot;')}">Result ${index + 1}</a></h3><p>A line of text about result ${index + 1}.</p></li>`);
    html(res, page(`Search: ${(url.searchParams.get('q') ?? '').replaceAll('<', '')}`, `<h1>Results</h1><p><a id="own" href="/search?q=more">More like this</a></p><ol id="results">${results.join('')}</ol>`));
  },

  // The input recorder (spec §10.4): what a page sees of the behavior engine.
  '/input/': (_req, res) => html(res, INPUT_PAGE),

  // The leave recorder (follow-up F28): how a page was left.
  '/leave/': (_req, res) => html(res, LEAVE_PAGE),
  '/leave/odd': (_req, res) => html(res, LEAVE_ODD_PAGE),
  '/leave/edge': (_req, res) => html(res, LEAVE_EDGE_PAGE),

  // What a list of links has to tell apart (spec §13).
  '/links': (_req, res, url) => html(res, linksPage(url)),

  // A page nested ten thousand elements deep by its script (spec §14, F97).
  '/deep': (_req, res, url) => html(res, deepPage(url)),

  // A page whose script stops yielding a moment after it loaded, and never
  // answers anything again (F103): `?after=N` milliseconds, 300 by default.
  '/spin': (_req, res, url) =>
    html(
      res,
      page(
        'Spin',
        `<p id="spin">This page stops answering.</p>
<script>
addEventListener('load', () => {
  setTimeout(() => {
    for (;;) {}
  }, ${Math.min(60_000, Math.max(0, Number(url.searchParams.get('after') ?? '300') || 0))});
});
</script>`,
      ),
    ),

  // What a page asks for once it has loaded (F542, F543): with `late=<ms>` it
  // asks 900 ms after its load and marks itself when the answer came after
  // that long, with `slow=<ms>` the same of an answer that begins at once and
  // ends after that long; with `unread` it reports something and never reads the answer,
  // which no cache may keep; with `stream` it reads one that never ends, with
  // `events` it opens an event stream; with `hang` it asks for what is not
  // answered; and with `frame=<address>` it opens that in a frame and takes
  // the frame away again.
  '/network': (_req, res) =>
    html(
      res,
      page(
        'Network',
        `<h1>Network</h1><script>
const how = new URL(location.href).searchParams;
const ask = (query, options) => fetch('/network/answer?' + query, options);
addEventListener('load', () => {
  if (how.has('late') || how.has('slow')) {
    setTimeout(() => {
      ask(how.has('late') ? 'ms=' + how.get('late') : 'ends=' + how.get('slow')).then((answer) => answer.text()).then(() => {
        document.body.dataset.answered = '1';
      });
      document.body.dataset.asked = '1';
    }, 900);
  }
  if (how.has('unread')) ask('ms=0&unkept', { method: 'POST', body: 'seen' });
  if (how.has('stream')) {
    ask('drips').then(async (answer) => {
      const reader = answer.body.getReader();
      while (!(await reader.read()).done);
    });
  }
  if (how.has('events')) new EventSource('/network/events');
  if (how.has('hang')) ask('ms=120000').catch(() => undefined);
  if (how.has('frame')) {
    const frame = document.createElement('iframe');
    frame.src = how.get('frame');
    frame.onload = () => setTimeout(() => {
      frame.remove();
      document.body.dataset.alone = '1';
    }, 700);
    document.body.append(frame);
  }
});
</script>`,
      ),
    ),
  '/network/answer': (_req, res, url) => {
    if (url.searchParams.has('drips')) {
      res.writeHead(200, { 'content-type': 'text/plain' });
      const drip = setInterval(() => res.write('.'), 200);
      res.on('close', () => clearInterval(drip));
      return;
    }
    const ends = url.searchParams.get('ends');
    if (ends !== null) {
      res.writeHead(200, { 'content-type': 'text/plain' });
      res.write('first');
      const last = setTimeout(() => res.end('last'), Number(ends));
      res.on('close', () => clearTimeout(last));
      return;
    }
    const headers = url.searchParams.has('unkept') ? { 'cache-control': 'no-store' } : {};
    const timer = setTimeout(() => send(res, 200, 'text/plain', 'ok', headers), Number(url.searchParams.get('ms') ?? '0'));
    res.on('close', () => clearTimeout(timer));
  },
  // Two pages a link leads from one to the other (F681). The first says
  // whether it came back as the browser had kept it. The second asks for what
  // is not answered, and goes back by its button or, with `by=itself`, 1.5 s
  // after its load; its other two give it another address and leave it there.
  '/network/first': (_req, res, url) =>
    html(
      res,
      page(
        'First',
        `<p><a id="onward" href="/network/second?by=${encodeURIComponent(url.searchParams.get('by') ?? '')}">Onward</a></p>
<script>addEventListener('pageshow', (event) => {
  const shown = Number(sessionStorage.getItem('shown') ?? '0') + 1;
  sessionStorage.setItem('shown', String(shown));
  if (shown % 2 === 0) document.body.dataset.kept = String(event.persisted);
});</script>`,
      ),
    ),
  '/network/second': (_req, res) =>
    html(
      res,
      page(
        'Second',
        `<p><button id="back" type="button" onclick="history.back()">Back</button> <button id="push" type="button" onclick="history.pushState(null, '', '/network/second/pushed')">Push</button> <a id="part" href="#there">Part</a></p>
<script>addEventListener('load', () => {
  fetch('/network/answer?ms=120000').catch(() => undefined);
  document.body.dataset.asked = '1';
  if (new URL(location.href).searchParams.get('by') === 'itself') setTimeout(() => history.back(), 1500);
});</script>`,
      ),
    ),
  '/network/events': (_req, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    res.write('data: 1\n\n');
  },

  // The activation recorder (spec §10.2): what a page is told of user
  // activation while an engine loads and reads it.
  '/activation/': (_req, res) => html(res, ACTIVATION_PAGE),

  '/__kage/requests': (_req, res) => json(res, requests),
  '/__kage/reports': (_req, res) => json(res, reports),
  '/__kage/reset': (_req, res) => {
    requests.length = 0;
    reports.length = 0;
    twice = 0;
    amounts = 0;
    flipped.clear();
    hungUp.clear();
    json(res, { ok: true });
  },
};

const server = http.createServer((req, res) => {
  const url = new URL(req.url ?? '/', `http://${req.headers.host ?? 'fixture.invalid'}`);
  if (url.pathname === '/__kage/report') {
    let body = '';
    req.on('data', (chunk) => (body += chunk));
    req.on('end', () => {
      try {
        reports.push(JSON.parse(body));
      } catch {
        reports.push({ unparsed: body.slice(0, 200) });
      }
      res.writeHead(204);
      res.end();
    });
    return;
  }
  if (!url.pathname.startsWith('/__kage/')) {
    // `at` is when the request came, in milliseconds of the clock: a test
    // that measures how long a persona took has the site's own word for it.
    // `from` is the address the request came from: behind the proxies of
    // a test's world, the proxy of the persona that asked.
    requests.push({ method: req.method, host: req.headers.host ?? null, path: url.pathname + url.search, headers: headerPairs(req), at: Date.now(), from: req.socket.remoteAddress ?? null });
  }
  // A page deep in a site that sets a cookie without a `Path`: the browser
  // gives it the page's directory, however long (F367).
  if (url.pathname.startsWith('/deep/')) {
    html(res, page('Deep', '<h1>Deep</h1>'), { 'set-cookie': 'deep=1; Max-Age=3600' });
    return;
  }
  const route = routes[url.pathname];
  if (route === undefined) {
    // The site a crawl reads (spec §13) lives in a file of its own.
    if (crawlRoute(req, res, url)) {
      return;
    }
    // The consent dialogs (F89), in a file of their own too.
    if (consentRoute(req, res, url)) {
      return;
    }
    html(res, page('Not found', '<h1>Not found</h1>'), {}, 404);
    return;
  }
  route(req, res, url);
});

server.listen(port, host, () => {
  process.stdout.write(`${JSON.stringify({ fixture_site: true, host, port: server.address().port })}\n`);
});
for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => server.close(() => process.exit(0)));
}
if (args.includes('--until-input-ends')) {
  // At once, whatever is still open: nobody is left to be answered.
  process.stdin.on('close', () => process.exit(0));
  process.stdin.on('error', () => process.exit(0));
  process.stdin.resume();
}
