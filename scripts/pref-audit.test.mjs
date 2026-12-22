// The Firefox runbook's account of the preferences a page or a server can
// see is the audit's (`scripts/audit-camoufox-prefs.mjs`): its two figures
// and its table were corrected by hand once, and nothing noticed when they
// and the evidence parted (F275).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');

const [header, ...rows] = read('docs/evidence/camoufox-156-prefs-audit.tsv')
  .trimEnd()
  .split('\n')
  .map((line) => line.split('\t'));
const seenBy = header.indexOf('who can see it');
const visible = rows.filter((row) => !row[seenBy].startsWith('none')).map(([name]) => name);

const runbook = read('docs/runbooks/engine-firefox.md');
const section = runbook.slice(
  runbook.indexOf('**Preferences a page or a server can see.**'),
  runbook.indexOf('## Input: the display'),
);

/** `a.{b,c}.d` as `a.b.d` and `a.c.d`. */
const spread = (name) => {
  const braces = /^(.*)\{(.*)\}(.*)$/.exec(name);
  return braces === null
    ? [name]
    : braces[2].split(',').map((part) => `${braces[1]}${part}${braces[3]}`);
};

test('every preference of the audit has been looked at', () => {
  assert.ok(seenBy > 0);
  assert.deepEqual(
    rows.filter((row) => row[seenBy] === '' || row.includes('new: review')),
    [],
  );
});

test('the runbook has the figures of the audit', () => {
  const said = /in (\d+) values a\s+page or a server can see \(of (\d+) that differ/.exec(section);
  assert.deepEqual(said?.slice(1).map(Number), [visible.length, rows.length]);
});

test('the runbook lists the preferences the audit calls visible, and no other', () => {
  const listed = section
    .split('\n')
    .filter((line) => line.startsWith('| `'))
    .flatMap((line) => {
      const names = [...line.split('|')[1].matchAll(/`([^`]+)`/g)].map((match) => match[1]);
      // `.name` stands for the row's first name with its last part changed.
      const stem = names[0].slice(0, names[0].lastIndexOf('.'));
      return names.flatMap((name) => spread(name.startsWith('.') ? `${stem}${name}` : name));
    });
  assert.deepEqual(listed.toSorted(), visible.toSorted());
});
