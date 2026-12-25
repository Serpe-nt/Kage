// The page's own look at its window, from its first script on; then what the
// address asks of it: to go on, to open tabs and windows, to move them.
const now = () => Math.round(performance.now() * 10) / 10;
const look = (of = window) => ({
  outer: `${of.outerWidth}x${of.outerHeight}`,
  at: `${of.screenX},${of.screenY}`,
  inner: `${of.innerWidth}x${of.innerHeight}`,
  screen: [of.screen.width, of.screen.height, of.screen.availWidth, of.screen.availHeight, of.screen.availLeft, of.screen.availTop].join(),
  dpr: of.devicePixelRatio,
});
const timeline = [[now(), look()]];
const began = timeline[0][0];
const marks = {};
let resizes = 0;
const note = () => {
  const seen = look();
  if (timeline.length < 40 && JSON.stringify(seen) !== JSON.stringify(timeline.at(-1)[1])) timeline.push([now(), seen]);
};
const tick = () => {
  note();
  if (performance.now() < began + 600) setTimeout(tick, 0);
};
tick();
addEventListener('resize', () => {
  resizes += 1;
  note();
});
addEventListener('DOMContentLoaded', () => {
  marks.parsed = [now(), look()];
});
const loaded = new Promise((resolve) => {
  addEventListener('load', () => {
    marks.load = [now(), look()];
    resolve();
  });
});
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const post = (path, body = {}) =>
  fetch(path, { method: 'POST', body: JSON.stringify(body) }).then((answer) => answer.json());
const asked = new URLSearchParams(location.search);

/** Waits for a hand's click where the address says so: a browser that blocks popups wants one. */
const clicked = () => {
  if (!asked.has('click')) return Promise.resolve();
  return new Promise((resolve) => {
    document.getElementById('go').addEventListener('click', resolve, { once: true });
    document.body.setAttribute('data-ready', '');
  });
};
/** Until the page in the other window told what it saw. */
const toldBy = async (other) => {
  for (const until = Date.now() + 12_000; Date.now() < until; await wait(50)) {
    try {
      if (other.told === true) return true;
    } catch {
      // Not of this origin yet.
    }
  }
  return false;
};

/** Opens so many tabs or windows, one after the other. */
const opens = async () => {
  const count = Number(asked.get('count'));
  for (let index = 0; index < count; index += 1) {
    await clicked();
    const slow = index % 2 === 0 ? '' : '&slow=400';
    const before = performance.now();
    const other = window.open(`/plain?kind=${asked.get('kind')}&n=${index}${slow}`, '_blank', asked.get('features') ?? '');
    const took = performance.now() - before;
    await post('/atonce', { took, seen: other === null ? null : look(other) });
    if (other === null) {
      await post('/lost', { what: `${asked.get('kind')} was not opened` });
    } else {
      if (!(await toldBy(other))) await post('/lost', { what: `${asked.get('kind')} told nothing` });
      other.close();
    }
    await wait(300);
    document.body.setAttribute(`data-done-${index}`, '');
  }
};

const STEPS = [
  ['moveTo', 300, 200],
  ['moveBy', 40, 30],
  ['resizeTo', 700, 500],
  ['moveTo', 300, 200],
  ['moveBy', 40, 30],
  ['resizeBy', 60, 40],
  ['moveTo', -200, -100],
  ['moveTo', 5000, 4000],
  ['resizeTo', 5000, 4000],
  ['moveTo', 0, 0],
];

/** Opens one window as a page may ask for it, or takes its own, and moves it about. */
const moves = async () => {
  await clicked();
  const features = asked.get('features');
  const other = asked.has('self') ? window : window.open('/plain?kind=moved', '_blank', features ?? '');
  const rows = [];
  if (other !== null) {
    rows.push(['at once', look(other), []]);
    if (other !== window) await toldBy(other);
    await wait(300);
    const say = async (what) => rows.push([what, look(other), (await post('/display')).windows]);
    await say('opened');
    for (const [index, [call, x, y]] of STEPS.entries()) {
      other[call](x, y);
      await wait(500);
      await say(`${index + 1}. ${call} ${x},${y}`);
    }
    if (other !== window) other.close();
  }
  await post('/moved', { name: asked.get('name'), round: asked.get('round'), rows });
  document.body.setAttribute('data-done-0', '');
};

loaded.then(async () => {
  await wait(650);
  note();
  await post('/report', {
    path: location.pathname, search: location.search, timeline, marks, resizes,
    history: history.length, focused: document.hasFocus(), visible: document.visibilityState, opener: opener !== null,
  });
  window.told = true;
  if (location.pathname === '/opens') await opens();
  if (location.pathname === '/moves') await moves();
  if (!asked.has('goes')) return;
  const { to } = await post('/next');
  if (to === null) document.body.setAttribute('data-end', '');
  else location.href = to;
});
