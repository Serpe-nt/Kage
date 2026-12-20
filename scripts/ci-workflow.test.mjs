// CI splits suites over jobs and judges the run by one check, `ci-ok`
// (docs/runbooks/repo.md, "What CI runs"). These tests hold the workflow to
// what it must not lose: a job nobody waits for, or a part no job runs.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const workflow = read('.github/workflows/ci.yaml');

/** The text of each job of ci.yaml, by its key. */
const jobs = new Map(
  workflow
    .slice(workflow.indexOf('\njobs:\n') + '\njobs:\n'.length)
    .split(/^(?=  [\w-]+:$)/m)
    .map((text) => [/^  ([\w-]+):$/m.exec(text)?.[1], text])
    .filter(([key]) => key !== undefined),
);

/** The items of a YAML block list of plain strings below `key:` in a job. */
function blockList(job, key) {
  const list = new RegExp(`^ +${key}:\\n((?: +- .*\\n)+)`, 'm').exec(jobs.get(job))?.[1];
  assert.ok(list, `no list ${key} in the job ${job}`);
  return list
    .trim()
    .split('\n')
    .map((line) => line.trim().slice('- '.length));
}

test('ci-ok waits for every job but the two that are no checks', () => {
  const noChecks = ['mutants', 'coverage-badge', 'ci-ok'];
  assert.deepEqual(
    blockList('ci-ok', 'needs').toSorted(),
    [...jobs.keys()].filter((key) => !noChecks.includes(key)).toSorted(),
  );
});

test('every end-to-end script is in one leg of e2e', () => {
  const scripts = /^e2e_scripts := "(.*)"$/m.exec(read('justfile'))[1].split(' ');
  assert.deepEqual(
    blockList('e2e', 'scripts').flatMap((leg) => leg.split(' ')).toSorted(),
    scripts.toSorted(),
  );
});

test('no image leaves its job but those a release publishes (ADR 0008)', () => {
  const images = /^published_images := "(.*)"$/m.exec(read('justfile'))[1].split(' ');
  const released = [...read('.github/workflows/release.yaml').matchAll(/^ +- name: (kage[\w-]*)$/gm)];
  assert.deepEqual(images, released.map(([, name]) => `${name}:dev`));
  assert.match(read('justfile'), /^    docker save \{\{ published_images \}\} \|/m);
  assert.equal(read('justfile').match(/docker save/g).length, 1);
  assert.doesNotMatch(workflow, /docker (save|push)/);
});

test('every part of the parity suites has a job', () => {
  const parts = Number(/^const PARITY_PARTS = (\d+);$/m.exec(read('sidecar/vitest.config.ts'))[1]);
  const listed = /^ +part: \[(.*)\]$/m.exec(jobs.get('node-parity'))[1].split(', ');
  const projects = ['chromium', 'firefox'].flatMap((engine) =>
    Array.from({ length: parts }, (_, index) => `parity-${engine}-${index + 1}`),
  );
  assert.deepEqual(listed.toSorted(), projects);
});
