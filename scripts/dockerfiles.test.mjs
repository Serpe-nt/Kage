// What the images take from the checkout must be readable by their user,
// whatever the umask the checkout was made under: COPY keeps its modes.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';

const folder = new URL('../deploy/docker/', import.meta.url);
const CHMOD = /^RUN chmod -R u=rwX,go=rX (\S+)$/;

/** The stages of a Dockerfile: the name of each and its instructions. */
function stagesOf(text) {
  const stages = [];
  const lines = text.replace(/^\s*#.*\n/gm, '').replaceAll('\\\n', ' ').split('\n');
  for (const line of lines.map((each) => each.trim())) {
    const from = /^FROM \S+ AS (\S+)$/.exec(line);
    if (from) stages.push({ name: from[1], steps: [] });
    else if (line !== '') stages.at(-1)?.steps.push(line);
  }
  return stages;
}

/** Whether an instruction copies from the build context. */
const copies = (step) => /^(?:COPY|ADD) /.test(step) && !/ --from=/.test(step);

/**
 * The copies whose files reach the last stage with the checkout's modes:
 * those of the last stage itself, and those of a stage it copies from that
 * no `chmod` of the whole folder follows. A stage that compiles hands on
 * what it made (`built`), not what it copied.
 */
function keptModes(text, built) {
  const stages = stagesOf(text);
  const last = stages.at(-1);
  const sources = last.steps.flatMap((step) => / --from=(\S+)/.exec(step)?.[1] ?? []);
  assert.deepEqual(
    sources.filter((source) => !stages.some(({ name }) => name === source)),
    [],
  );
  return [
    ...last.steps.filter(copies),
    ...stages
      .filter(({ name }) => sources.includes(name) && !built.includes(name))
      .flatMap(({ steps }) => {
        const mended = steps.findLastIndex((step) => CHMOD.test(step));
        return steps.filter((step, at) => copies(step) && at > mended);
      }),
  ];
}

test('no image keeps the modes of the checkout it was built from', () => {
  // kage's `builder` hands on its /out, filled by `install` with a mode.
  const built = { 'kage.Dockerfile': ['builder'], 'sidecar.Dockerfile': [] };
  assert.deepEqual(readdirSync(folder).sort(), Object.keys(built));
  for (const [file, stages] of Object.entries(built)) {
    assert.deepEqual(keptModes(readFileSync(new URL(file, folder), 'utf8'), stages), [], file);
  }
});

test('a copy that keeps them is found', () => {
  const after = 'FROM a AS deps\nCOPY b ./\nRUN chmod -R u=rwX,go=rX .\nCOPY c ./\n';
  const last = 'FROM a AS runtime\nCOPY --from=deps /x /x\n';
  assert.deepEqual(keptModes(`${after}${last}COPY d /d\n`, []), ['COPY d /d', 'COPY c ./']);
  assert.deepEqual(keptModes(`FROM a AS deps\nCOPY b ./\n${last}`, []), ['COPY b ./']);
  assert.deepEqual(keptModes(`FROM a AS deps\nCOPY b ./\n${last}`, ['deps']), []);
});
