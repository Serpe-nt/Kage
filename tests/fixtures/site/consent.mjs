// The consent dialogs of the fixture site (F89, ADR 0018): pages that show
// a dialog the way the common consent platforms lay theirs out, written by
// hand from what their markup looks like in a browser. No platform's script
// is fetched, copied or run; nothing here is a real site.
//
//   /consent/onetrust        a banner at the foot of the page over a dark
//                            filter that covers it, with "Reject All",
//                            "Accept All Cookies" and "Cookies Settings";
//                            the answer is kept in a cookie for a year.
//                            `?controls=wheel`: its buttons are drawn only
//                            once the wheel has turned
//   /consent/didomi          a modal in the middle of a backdrop that covers
//                            the page; the answer is kept in a cookie
//   /consent/usercentrics    a banner inside the open shadow root of its
//                            host; the answer is kept in local storage
//   /consent/text            a dialog of no known platform: a box of class
//                            `cookie-hinweis` with two German buttons, and
//                            the same words on a button of the page that is
//                            no consent dialog's (a filter of a list).
//                            `?leaves=<url>`: an answer sends the tab there;
//                            `?writes=<path>`: it only writes that address
//                            into the address bar; `?opens=<url>`: it opens
//                            a tab there; `?picks`: a file to choose; `?reloads=<ms>`: it loads the page
//                            again that much later
//   /consent/settings-only   a banner that hides its refusal on a second
//                            layer: "Accept All Cookies" and "Cookies
//                            Settings" only. Its settings open a preference
//                            centre over the page; `?layer=` says what it
//                            holds: `reject` (the default) a "Reject All",
//                            `save` no refusal and a "Confirm My Choices"
//                            with every choice off, `on` the same with one
//                            choice on, `extra` every choice of the usual
//                            kind off and a switch of another kind on,
//                            `none` neither control ("Allow All" only). A
//                            choice the page sees turned reports `toggled`.
//   /consent/footer          a cookie notice of no platform written into the
//                            page a screen and a half down, not over it:
//                            seen only once the persona has scrolled to it.
//                            `?at=0.2`: over the page instead, shown once
//                            it is scrolled to where a reader of that
//                            share stops (less than a third of a notch short)
//                            `?settings-only=1`: only a "Cookie-Einstellungen"
//                            link in a cookie footer, a way back to the
//                            settings that is no dialog
//   /consent/text-settings   a box of no platform with "Alle akzeptieren" and
//                            "Einstellungen"; the settings, in the same box,
//                            hold two checkboxes, a toggle button
//                            (`aria-pressed`) and "Auswahl speichern".
//                            `?layer=save`: every choice off; `?layer=on`:
//                            the toggle button pressed; `?layer=each`: a
//                            choice on, with an "Ablehnen" of its own;
//                            `?layer=twice`: two choices on, each with an
//                            "Alle ablehnen" of its own
//   /consent/accept-only     a box of no platform with "Alle akzeptieren"
//                            alone, and in the page, in a box of its own
//                            with a cookie's name, an "Einstellungen" that
//                            is not the dialog's
//   /consent/named           boxes that a class name alone marks. `?box=club`: an
//                            invitation with "Decline" and "Join"; `terms`: new
//                            terms with "Decline", "Accept" and "Settings";
//                            `word`: a cookie dialog with "Decline" and
//                            "Accept"; `both`: the invitation, and a cookie
//                            dialog with "Reject all" and "Accept all";
//                            `beside`: the new terms, and that cookie dialog
//   /consent/none            the same page with no dialog at all
//
// `?late=<ms>` shows the dialog that long after `load`, `?on=<event>` as the
// page first hears that event, `wheel` say; `?run=<name>` tells
// one load from the next in the reports; `?saves=<path>` has the browser save
// that file after `load`, or with `?on=` as the page hears that; `?tells`
// reports what the page hears of its focus and of keys (`heard`); `?turns`
// reports the first turn of
// the wheel (`turned`): how long after `load` it came, how often the mouse
// moved before it, and what the page was told of the focus and of being
// shown between the first press and it. Every page reports once it has
// decided whether to show its dialog (`shown`), and every click on a
// control of a dialog or on the page's own button (`clicked`), with what a
// site sees of it: whether the browser says a person did it, the pointer
// that pressed, how often the mouse moved and the wheel turned before, and
// how many changes of the document no script of the page made. The
// OneTrust pages carry the platform's loader as a script tag from the
// start (an empty file here), as a site does, so that a dialog it shows
// late has a marker before it shows.

const TEXT =
  "The reading room keeps its letters in drawers of oak, sorted by the year they arrived and " +
  "by the river town they came from. A visitor asks for a drawer at the desk and reads at one " +
  "of the long tables under the windows, where the light stays even through the afternoon. ";

/** A long page to read under the dialog: paragraphs and a few links. */
function body(title) {
  const paragraphs = Array.from(
    { length: 28 },
    (_, index) =>
      `<p>${TEXT.repeat(2 + (index % 3))}</p>${index % 7 === 3 ? `<p><a href="/consent/none?from=${index}">More of the reading room</a></p>` : ""}`,
  );
  return `<header><h1>${title}</h1></header><main>${paragraphs.join("\n")}</main>`;
}

/** What every page of a dialog does: when to show it, and what to report. */
function script(platform, setup) {
  return `<script>
(() => {
  const run = new URLSearchParams(location.search).get('run') || '';
  const late = Number(new URLSearchParams(location.search).get('late') || '0');
  const report = (what) => navigator.sendBeacon('/__kage/report', JSON.stringify({ page: 'consent', platform: ${JSON.stringify(platform)}, run, ...what }));
  let moves = 0;
  let wheels = 0;
  let pointer = null;
  let foreign = 0;
  addEventListener('mousemove', () => { moves += 1; }, true);
  addEventListener('wheel', () => { wheels += 1; }, { capture: true, passive: true });
  addEventListener('pointerdown', (event) => { pointer = event.pointerType; }, true);
  if (new URLSearchParams(location.search).has('turns')) {
    let loaded = 0;
    const told = [];
    addEventListener('load', () => { loaded = performance.now(); });
    for (const type of ['blur', 'focus', 'visibilitychange']) addEventListener(type, () => { if (pointer !== null) told.push(type); }, true);
    addEventListener('wheel', () => report({ turned: Math.round(performance.now() - loaded), moves, told }), { capture: true, passive: true, once: true });
  }
  const asks = new URLSearchParams(location.search);
  if (asks.has('saves')) addEventListener(asks.get('on') ?? 'load', () => setTimeout(() => { location.href = asks.get('saves'); }, 0), { capture: true, passive: true, once: true });
  if (asks.has('tells')) for (const type of ['blur', 'focus', 'keydown', 'keyup', 'visibilitychange']) addEventListener(type, (event) => report({ heard: type + '@' + (event.target === window ? 'window' : event.target.nodeName) }), true);
  const observer = new MutationObserver((records) => { foreign += records.length; });
  observer.observe(document.documentElement, { childList: true, subtree: true, attributes: true, characterData: true });
  // What the page's own script changes is no one else's.
  const own = (change) => { change(); observer.takeRecords(); };
  const clicked = (control, event) => report({
    clicked: control,
    trusted: event.isTrusted,
    pointer,
    moves,
    wheels,
    foreign: foreign + observer.takeRecords().length,
  });
  const cookie = (name) => (document.cookie.match(new RegExp('(?:^|; )' + name + '=([^;]*)')) || [])[1] || null;
  const keep = (name, value) => { document.cookie = name + '=' + value + '; Max-Age=31536000; Path=/; SameSite=Lax'; };
  const setup = ${setup};
  const show = () => own(() => setup({ own, clicked, cookie, keep, report }));
  const start = () => {
    if (asks.has('on')) addEventListener(asks.get('on'), show, { capture: true, passive: true, once: true });
    else if (late > 0) setTimeout(show, late);
    else show();
  };
  if (document.readyState === 'complete') start(); else addEventListener('load', start);
})();
</script>`;
}

const page = (title, dialog, head = "") =>
  `<!doctype html><html lang="de"><head><meta charset="utf-8"><title>${title}</title>${head}
<style>
body { font: 16px/1.5 sans-serif; margin: 0 auto; max-width: 760px; padding: 0 16px; }
.cover { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.5); z-index: 1000; }
.bar { position: fixed; left: 0; right: 0; bottom: 0; background: #fff; padding: 20px 32px; z-index: 1001; box-shadow: 0 -2px 12px rgba(0, 0, 0, 0.3); }
.modal { position: fixed; left: 50%; top: 50%; transform: translate(-50%, -50%); width: 520px; background: #fff; padding: 24px; z-index: 1001; }
button { font: inherit; padding: 10px 18px; margin: 6px 8px 0 0; cursor: pointer; }
</style></head><body>${body(title)}${dialog}</body></html>`;

/** A dialog's own script: `setup` builds and wires it, given the helpers of {@link script}. */
const ONETRUST = (withReject) => `({ own, clicked, cookie, keep, report }) => {
  const layer = new URLSearchParams(location.search).get('layer') || 'reject';
  const shown = cookie('OptanonAlertBoxClosed') === null;
  report({ shown });
  if (!shown) return;
  const root = document.createElement('div');
  root.id = 'onetrust-consent-sdk';
  root.innerHTML = '<div class="onetrust-pc-dark-filter cover"></div>'
    + '<div id="onetrust-banner-sdk" class="otFlat bar" role="region" aria-label="Cookie banner">'
    + '<div id="onetrust-policy"><p id="onetrust-policy-text">We use cookies to show you the reading room as you left it, and to count our visitors.</p></div>'
    + '<div id="onetrust-button-group-parent"><div id="onetrust-button-group">'
    + '<button id="onetrust-pc-btn-handler">Cookies Settings</button>'
    + ${withReject ? `'<button id="onetrust-reject-all-handler">Reject All</button>'` : `''`}
    + '<button id="onetrust-accept-btn-handler">Accept All Cookies</button>'
    + '</div></div></div>';
  document.body.appendChild(root);
  if (new URLSearchParams(location.search).get('controls') === 'wheel') {
    const group = document.getElementById('onetrust-button-group');
    group.style.display = 'none';
    addEventListener('wheel', () => own(() => { group.style.display = ''; }), { once: true, passive: true });
  }
  const answer = (control, groups) => (event) => {
    clicked(control, event);
    if (groups === null) return;
    own(() => {
      keep('OptanonAlertBoxClosed', new Date().toISOString());
      keep('OptanonConsent', encodeURIComponent('groups=' + groups));
      root.remove();
    });
  };
  const reject = document.getElementById('onetrust-reject-all-handler');
  if (reject) reject.addEventListener('click', answer('reject', 'C0001:1,C0002:0,C0003:0,C0004:0'));
  document.getElementById('onetrust-accept-btn-handler').addEventListener('click', answer('accept', 'C0001:1,C0002:1,C0003:1,C0004:1'));
  // The preference centre the settings open: a layer of its own over the page.
  const centre = () => {
    const banner = document.getElementById('onetrust-banner-sdk');
    if (banner) banner.style.display = 'none';
    const pc = document.createElement('div');
    pc.id = 'onetrust-pc-sdk';
    pc.className = 'otPcCenter modal';
    pc.setAttribute('role', 'dialog');
    pc.setAttribute('aria-label', 'Preference center');
    pc.style.zIndex = '1002';
    const choice = (id, name, on, fixed) => '<div class="ot-cat-item"><label>' + name
      + ' <input type="checkbox" class="category-switch-handler" id="ot-group-id-' + id + '"'
      + (on ? ' checked' : '') + (fixed ? ' disabled' : '') + '></label></div>';
    pc.innerHTML = '<h2>Privacy Preference Center</h2>'
      + (layer === 'reject' ? '<button class="ot-pc-refuse-all-handler">Reject All</button>' : '')
      + choice('C0001', 'Strictly Necessary Cookies', true, true)
      + choice('C0002', 'Performance Cookies', layer === 'on', false)
      + choice('C0004', 'Targeting Cookies', false, false)
      + (layer === 'extra' ? '<button type="button" role="switch" aria-checked="true" id="legitimate">Legitimate interest</button>' : '')
      + (layer === 'none'
        ? '<button id="accept-recommended-btn-handler">Allow All</button>'
        : '<button class="save-preference-btn-handler onetrust-close-btn-handler">Confirm My Choices</button>');
    document.getElementById('onetrust-consent-sdk').appendChild(pc);
    for (const input of pc.querySelectorAll('input')) {
      input.addEventListener('change', (event) => report({ toggled: event.target.id, trusted: event.isTrusted }));
    }
    const groups = () => Array.from(pc.querySelectorAll('input'), (input) => input.id.slice(12) + ':' + (input.checked ? 1 : 0)).join(',');
    const refuse = pc.querySelector('.ot-pc-refuse-all-handler');
    if (refuse) refuse.addEventListener('click', answer('reject', 'C0001:1,C0002:0,C0004:0'));
    const save = pc.querySelector('.save-preference-btn-handler');
    if (save) save.addEventListener('click', (event) => answer('save', groups())(event));
    const all = pc.querySelector('#accept-recommended-btn-handler');
    if (all) all.addEventListener('click', answer('accept', 'C0001:1,C0002:1,C0004:1'));
  };
  document.getElementById('onetrust-pc-btn-handler').addEventListener('click', (event) => {
    clicked('settings', event);
    own(centre);
  });
}`;

const DIDOMI = `({ own, clicked, cookie, keep, report }) => {
  const shown = cookie('didomi_token') === null;
  report({ shown });
  if (!shown) return;
  const host = document.createElement('div');
  host.id = 'didomi-host';
  host.innerHTML = '<div class="didomi-popup-backdrop cover"><div id="didomi-popup" class="didomi-popup-container modal" role="dialog" aria-label="Your consent">'
    + '<div id="didomi-notice"><h2>We value your privacy</h2><p>The reading room and its partners store information on your device.</p>'
    + '<button id="didomi-notice-learn-more-button" class="didomi-components-button">Learn more</button>'
    + '<button id="didomi-notice-disagree-button" class="didomi-components-button">Disagree and close</button>'
    + '<button id="didomi-notice-agree-button" class="didomi-components-button">Agree and close</button>'
    + '</div></div></div>';
  document.body.appendChild(host);
  const answer = (control, purposes) => (event) => {
    clicked(control, event);
    own(() => {
      keep('didomi_token', btoa(JSON.stringify({ purposes })));
      host.remove();
    });
  };
  document.getElementById('didomi-notice-disagree-button').addEventListener('click', answer('reject', { enabled: [], disabled: ['analytics', 'ads'] }));
  document.getElementById('didomi-notice-agree-button').addEventListener('click', answer('accept', { enabled: ['analytics', 'ads'], disabled: [] }));
}`;

const USERCENTRICS = `({ own, clicked, report }) => {
  const shown = localStorage.getItem('uc_settings') === null;
  report({ shown });
  if (!shown) return;
  const host = document.createElement('div');
  host.id = 'usercentrics-root';
  document.body.appendChild(host);
  const root = host.attachShadow({ mode: 'open' });
  root.innerHTML = '<style>.cover{position:fixed;inset:0;background:rgba(0,0,0,.5);z-index:1000}'
    + '.bar{position:fixed;left:0;right:0;bottom:0;background:#fff;padding:20px 32px;z-index:1001}'
    + 'button{font:16px sans-serif;padding:10px 18px;margin:6px 8px 0 0}</style>'
    + '<div class="cover"></div>'
    + '<div data-testid="uc-default-banner" class="bar" role="dialog" aria-label="Privacy settings">'
    + '<p>We use technologies such as cookies to read and store information on your device.</p>'
    + '<button data-testid="uc-more-button">Settings</button>'
    + '<button data-testid="uc-deny-all-button">Deny</button>'
    + '<button data-testid="uc-accept-all-button">Accept All</button>'
    + '</div>';
  const answer = (control, consent) => (event) => {
    clicked(control, event);
    own(() => {
      localStorage.setItem('uc_settings', JSON.stringify({ consent }));
      host.remove();
    });
  };
  root.querySelector('[data-testid="uc-deny-all-button"]').addEventListener('click', answer('reject', false));
  root.querySelector('[data-testid="uc-accept-all-button"]').addEventListener('click', answer('accept', true));
}`;

const TEXT_DIALOG = `({ own, clicked, cookie, keep, report }) => {
  // The page's own button that says the same: a filter of a list, no consent's.
  const filter = document.createElement('div');
  filter.className = 'filter';
  filter.innerHTML = '<p>Show letters from every town</p><button id="decoy" type="button">Alle ablehnen</button>';
  document.querySelector('main').prepend(filter);
  document.getElementById('decoy').addEventListener('click', (event) => clicked('decoy', event));
  const shown = cookie('cookie_hinweis') === null;
  report({ shown });
  if (!shown) return;
  const box = document.createElement('div');
  box.className = 'cookie-hinweis bar';
  box.innerHTML = '<p>Diese Seite verwendet Cookies.</p>'
    + '<a href="/consent/none?from=privacy">Datenschutz</a> '
    + '<button type="button" class="knopf-nein">Alle ablehnen</button>'
    + '<button type="button" class="knopf-ja">Alle akzeptieren</button>';
  document.body.appendChild(box);
  const answer = (control) => (event) => {
    clicked(control, event);
    own(() => {
      keep('cookie_hinweis', control);
      box.remove();
    });
    const asked = new URLSearchParams(location.search);
    if (asked.has('picks')) Object.assign(document.createElement('input'), { type: 'file' }).showPicker();
    if (asked.has('opens')) window.open(asked.get('opens'), '_blank');
    if (asked.has('reloads')) setTimeout(() => location.reload(), Number(asked.get('reloads')));
    if (asked.has('leaves')) location.href = asked.get('leaves');
    if (asked.has('writes')) history.pushState({}, '', asked.get('writes'));
  };
  box.querySelector('.knopf-nein').addEventListener('click', answer('reject'));
  box.querySelector('.knopf-ja').addEventListener('click', answer('accept'));
}`;

const FOOTER = `({ own, clicked, cookie, keep, report }) => {
  const settingsOnly = new URLSearchParams(location.search).get('settings-only') === '1';
  const shown = settingsOnly || cookie('fusszeile') === null;
  report({ shown });
  if (!shown) return;
  const notice = document.createElement('div');
  if (settingsOnly) {
    notice.className = 'cookie-footer';
    notice.innerHTML = '<a href="#" id="again">Cookie-Einstellungen</a>';
    document.body.appendChild(notice);
    notice.querySelector('#again').addEventListener('click', (event) => clicked('settings', event));
    return;
  }
  notice.className = 'cookie-notice';
  notice.innerHTML = '<p>Diese Seite verwendet Cookies.</p>'
    + '<button type="button" class="nein">Alle ablehnen</button>'
    + '<button type="button" class="ja">Alle akzeptieren</button>';
  const at = Number(new URLSearchParams(location.search).get('at'));
  if (at > 0) {
    // Over the page, once it is scrolled to where the reader stops for the
    // share at, and not before: only the last turn of the wheel brings it.
    notice.style.cssText = 'position:fixed;left:0;right:0;bottom:0;padding:1em;background:#eee';
    // How far one notch of the wheel goes, from the wheel's own events:
    // the reader stops once it is less than a third of one short.
    let notch = 0;
    addEventListener('wheel', (event) => {
      notch = Math.max(notch, Math.abs(event.deltaY) * (event.deltaMode === 1 ? 16 : 1));
    }, { passive: true });
    const appear = () => {
      const scrollable = document.documentElement.scrollHeight - innerHeight;
      if (notice.isConnected || at * scrollable - scrollY >= Math.max(8, notch / 3)) return;
      removeEventListener('scroll', appear);
      own(() => document.body.appendChild(notice));
    };
    addEventListener('scroll', appear);
  } else {
    // In the page, a screen and a half down: out of the first view.
    notice.style.cssText = 'position:absolute;left:0;right:0;top:' + Math.round(innerHeight * 1.5) + 'px;padding:1em;background:#eee';
    document.body.appendChild(notice);
  }
  const answer = (control) => (event) => {
    clicked(control, event);
    own(() => { keep('fusszeile', control); notice.remove(); });
  };
  notice.querySelector('.nein').addEventListener('click', answer('reject'));
  notice.querySelector('.ja').addEventListener('click', answer('accept'));
}`;

const TEXT_SETTINGS = `({ own, clicked, cookie, keep, report }) => {
  const layer = new URLSearchParams(location.search).get('layer') || 'save';
  const shown = cookie('hinweis_wahl') === null;
  report({ shown });
  if (!shown) return;
  const box = document.createElement('div');
  box.className = 'cookie-hinweis bar';
  box.innerHTML = '<p>Diese Seite verwendet Cookies.</p>'
    + '<button type="button" class="mehr">Einstellungen</button>'
    + '<button type="button" class="ja">Alle akzeptieren</button>';
  document.body.appendChild(box);
  const done = (control, kept) => (event) => {
    clicked(control, event);
    own(() => { keep('hinweis_wahl', kept); box.remove(); });
  };
  box.querySelector('.ja').addEventListener('click', done('accept', 'alle'));
  box.querySelector('.mehr').addEventListener('click', (event) => {
    clicked('settings', event);
    own(() => {
      const partner = (says) => layer === 'each' || layer === 'twice'
        ? '<label>Partner <input type="checkbox" checked></label><button type="button" class="wahl">' + says + '</button> '
        : '';
      box.innerHTML = '<p>Ihre Auswahl</p>'
        + '<label>Notwendig <input type="checkbox" checked disabled></label> '
        + (layer === 'each' ? partner('Ablehnen') : partner('Alle ablehnen') + partner('Alle ablehnen'))
        + '<label>Werbung <input type="checkbox" class="wahl"></label> '
        + '<button type="button" class="wahl" aria-pressed="' + (layer === 'on') + '">Statistik</button>'
        + '<button type="button" class="sichern">Auswahl speichern</button>';
      for (const choice of box.querySelectorAll('.wahl')) {
        choice.addEventListener('click', (event) => report({ toggled: choice.className, trusted: event.isTrusted }));
      }
      box.querySelector('.sichern').addEventListener('click', done('save', 'auswahl'));
    });
  });
}`;

const ACCEPT_ONLY = `({ own, clicked, report }) => {
  report({ shown: true });
  const links = document.createElement('div');
  links.className = 'cookie-links';
  links.innerHTML = '<a href="#" id="elsewhere">Einstellungen</a>';
  document.querySelector('main').prepend(links);
  links.querySelector('a').addEventListener('click', (event) => clicked('elsewhere', event));
  const box = document.createElement('div');
  box.className = 'cookie-hinweis bar';
  box.innerHTML = '<p>Diese Seite verwendet Cookies.</p><button type="button">Alle akzeptieren</button>';
  document.body.appendChild(box);
  box.querySelector('button').addEventListener('click', (event) => { clicked('accept', event); own(() => box.remove()); });
}`;

const NAMED = `({ own, clicked, report }) => {
  const asked = new URLSearchParams(location.search).get('box');
  const boxes = {
    club: ['cookie-club-invite', 'top: 0; bottom: auto', 'Welcome to the Cookie Club', ['Decline', 'Join']],
    terms: ['privacy-box', 'top: 0; bottom: auto', 'Our terms changed.', ['Decline', 'Accept', 'Settings']],
    word: ['cookie-bar', '', 'This site uses cookies.', ['Decline', 'Accept']],
    all: ['cookie-bar', '', 'This site uses cookies.', ['Reject all', 'Accept all']],
  };
  report({ shown: true });
  for (const name of { both: ['club', 'all'], beside: ['terms', 'all'] }[asked] || [asked]) {
    const [marks, style, says, buttons] = boxes[name];
    const box = document.createElement('div');
    box.className = marks + ' bar';
    box.style.cssText = style;
    box.innerHTML = '<p>' + says + '</p>' + buttons.map((label) => '<button type="button">' + label + '</button>').join('');
    document.body.appendChild(box);
    for (const button of box.querySelectorAll('button')) {
      button.addEventListener('click', (event) => { clicked(name + ' ' + button.textContent, event); own(() => box.remove()); });
    }
  }
}`;

const NONE = `({ report }) => { report({ shown: false }); }`;

/** The loader a site that uses OneTrust names in its head. */
const STUB =
  '<script src="/consent/otSDKStub.js" data-domain-script="fixture"></script>';

const PAGES = {
  "/consent/onetrust": [
    "Reading room (onetrust)",
    "onetrust",
    ONETRUST(true),
    STUB,
  ],
  "/consent/didomi": ["Reading room (didomi)", "didomi", DIDOMI],
  "/consent/usercentrics": [
    "Reading room (usercentrics)",
    "usercentrics",
    USERCENTRICS,
  ],
  "/consent/text": ["Reading room (text)", "text", TEXT_DIALOG],
  "/consent/settings-only": [
    "Reading room (settings only)",
    "onetrust",
    ONETRUST(false),
    STUB,
  ],
  "/consent/footer": ["Reading room (footer)", "text", FOOTER],
  "/consent/text-settings": [
    "Reading room (text settings)",
    "text",
    TEXT_SETTINGS,
  ],
  "/consent/accept-only": ["Reading room (accept only)", "text", ACCEPT_ONLY],
  "/consent/named": ["Reading room (named)", "text", NAMED],
  "/consent/none": ["Reading room", "none", NONE],
};

/**
 * Answers a request for a consent page; false for any other address.
 *
 * @param {import('node:http').IncomingMessage} _req
 * @param {import('node:http').ServerResponse} res
 * @param {URL} url
 */
export function consentRoute(_req, res, url) {
  if (url.pathname === "/consent/otSDKStub.js") {
    res.writeHead(200, {
      "content-type": "text/javascript",
      "cache-control": "no-store",
    });
    res.end("// The loader of the fixture: it loads nothing.\n");
    return true;
  }
  const found = PAGES[url.pathname];
  if (found === undefined) {
    return false;
  }
  const [title, platform, setup, head = ""] = found;
  res.writeHead(200, {
    "content-type": "text/html; charset=utf-8",
    "cache-control": "no-store",
  });
  res.end(page(title, script(platform, setup), head));
  return true;
}
