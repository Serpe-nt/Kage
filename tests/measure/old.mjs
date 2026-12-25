// old.mjs NOW OLD: puts the test of F507 and its page, as the checkout NOW has
// them, into the checkout OLD of an earlier release. Nothing else changes.
import { readFileSync, writeFileSync } from 'node:fs';

const [now, old] = process.argv.slice(2);
/** The text from the only place of one line up to the next place of another. */
const cut = (text, from, to) => {
  if (text.split(from).length !== 2) throw new Error(`not there once: ${from}`);
  const start = text.indexOf(from);
  const end = text.indexOf(to, start);
  if (end < 0) throw new Error(`not after it: ${to}`);
  return text.slice(start, end);
};
const put = (file, from, to, before) => {
  const part = cut(readFileSync(`${now}/${file}`, 'utf8'), from, to);
  const text = readFileSync(`${old}/${file}`, 'utf8');
  if (text.split(before).length !== 2) throw new Error(`not there once in the old one: ${before}`);
  writeFileSync(`${old}/${file}`, text.replace(before, () => part + before));
  console.log(`${file}: ${part.split('\n').length - 1} lines`);
};
const next = "    it('goes back to the flow’s page from a window of its own size, and types there (F281)'";
put('sidecar/packages/engine-core/src/testing/parity.ts', "    it('tells a page the size of a window as it opens it (F507)'", next, next);
put('tests/fixtures/site/server.mjs', "  '/looks': (_req, res, url) =>\n", '  // A page whose button has the browser show a dialog', "  '/landing': (_req, res) =>");
