// CI splits suites over jobs and judges the run by one check, `ci-ok`
// (docs/runbooks/repo.md, "What CI runs"). These tests hold the workflows to
// what they must not lose: a job nobody waits for, a part no job runs, a
// failure that counts as a pass, an image that must not leave its job. Each
// rule is a function that names what breaks it, and is itself tried on a
// workflow that does (F284).
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { parseYaml } from './yaml.mjs';

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const list = (path) => readdirSync(new URL(`../${path}`, import.meta.url));

/** Every workflow and composite action, parsed, by its path. */
const files = new Map(
  [
    ...list('.github/workflows').map((name) => `.github/workflows/${name}`),
    ...list('.github/actions').map((name) => `.github/actions/${name}/action.yml`),
  ].map((path) => [path, parseYaml(read(path))]),
);
const ci = files.get('.github/workflows/ci.yaml');
const release = files.get('.github/workflows/release.yaml');
const e2eScripts = /^e2e_scripts := "(.*)"$/m.exec(read('justfile'))[1].split(' ');
const publishedImages = /^published_images := "(.*)"$/m.exec(read('justfile'))[1].split(' ');

/** The jobs of ci.yaml that are no checks: `ci-ok` waits for all others. */
const NO_CHECKS = ['mutants', 'coverage-badge', 'ci-ok'];

/**
 * The only places where a failure may be passed over, and why. The step of
 * load-images is followed by one that builds what it could not load, and
 * that one fails like any other ("the images are loaded or built").
 */
const MAY_FAIL = new Set([
  '.github/workflows/ci.yaml: jobs.mutants', // report only, and no check
  '.github/actions/load-images/action.yml: runs.steps[download]',
]);

/** The jobs `ci-ok` does not wait for though they are checks, and those it names in vain. */
function unwaited(workflow) {
  const checks = Object.keys(workflow.jobs).filter((job) => !NO_CHECKS.includes(job));
  const needs = [workflow.jobs['ci-ok'].needs].flat();
  return [
    ...checks.filter((job) => !needs.includes(job)),
    ...needs.filter((job) => !checks.includes(job)),
  ];
}

/** The end-to-end scripts that are in no leg of `e2e`, or in more than one. */
function misplacedScripts(workflow, scripts) {
  const legs = workflow.jobs.e2e.strategy.matrix.scripts.flatMap((leg) => leg.split(' '));
  return [...new Set([...scripts, ...legs])].filter(
    (name) => !scripts.includes(name) || legs.filter((leg) => leg === name).length !== 1,
  );
}

/**
 * The projects of the sidecar's vitest configuration that no job runs, or
 * more than one, and the parts jobs run that are no project. It reads the
 * names as the configuration writes them: a literal `name`, and the parity
 * suites' by their number.
 */
function misplacedParts(workflow, config) {
  const count = Number(/^const PARITY_PARTS = (\d+);$/m.exec(config)[1]);
  const projects = [
    ...[...config.matchAll(/\bname: '([^']+)'/g)].map(([, name]) => name),
    ...['chromium', 'firefox'].flatMap((engine) =>
      Array.from({ length: count }, (_, index) => `parity-${engine}-${index + 1}`),
    ),
  ];
  const parts = Object.values(workflow.jobs).flatMap((job) =>
    (job.steps ?? []).flatMap(({ run }) => {
      const part = /^just test-node-part (.+)$/m.exec(run ?? '')?.[1];
      if (part === undefined) return [];
      return part === '${{ matrix.part }}' ? job.strategy.matrix.part : [part];
    }),
  );
  return [...new Set([...projects, ...parts])].filter(
    (name) => !projects.includes(name) || parts.filter((part) => part === name).length !== 1,
  );
}

/** Every place that says `continue-on-error`, whatever its value: an expression counts too. */
function passedOver(path, value, at = []) {
  if (value === null || typeof value !== 'object') return [];
  const here =
    'continue-on-error' in value && value['continue-on-error'] !== false
      ? [`${path}: ${at.join('.').replaceAll('.[', '[')}`]
      : [];
  return [
    ...here,
    ...Object.entries(value).flatMap(([key, below]) =>
      passedOver(path, below, [
        ...at,
        Array.isArray(value) ? `[${below?.id ?? below?.name ?? key}]` : key,
      ]),
    ),
  ];
}

/** Every step of a workflow or a composite action. */
const stepsOf = (file) => [
  ...(file.runs?.steps ?? []),
  ...Object.values(file.jobs ?? {}).flatMap((job) => job.steps ?? []),
];

/** Every text in a value, however deep, with a shell's continued lines joined. */
const textsIn = (value) =>
  value !== null && typeof value === 'object'
    ? Object.values(value).flatMap(textsIn)
    : [String(value).replaceAll('\\\n', ' ')];

/** The ways a command takes an image, or a build's layers, out of a job. */
const TAKES_OUT = [
  // docker save, docker image push, docker compose push, docker --log-level x save
  /\bdocker\b[^\n;|&]*\s(?:save|push|export|commit)\b/,
  // docker build --push, --output type=..., -o type=..., --cache-to type=...
  /--push\b|\B(?:--output|-o)[ =]["']?type=|--cache-to\b/,
  /\b(?:skopeo|crane|regctl|oras)\b/,
  // `just save-images` saves the published images: not with another list.
  /\bpublished_images\b/,
];

/**
 * The steps that could hand an image on by themselves, whether the command
 * is what they run or an input of theirs, and those that push with docker's
 * action. `just save-images` is the way out, and saves the published ones
 * only. It reads the commands it knows: a tool of another name gets by.
 */
function handedOn(file) {
  return stepsOf(file)
    .filter(
      ({ name: _, ...step }) =>
        textsIn(step).some((text) => TAKES_OUT.some((way) => way.test(text))) ||
        /^docker\/(?:build-push|bake)-action@/.test(step.uses ?? ''),
    )
    .map((step) => step.name ?? step.id ?? step.run ?? step.uses);
}

test('ci-ok waits for every job but those that are no checks', () => {
  assert.deepEqual(unwaited(ci), []);
  // A comment behind the job's key hid it from an earlier form of this test.
  const more = parseYaml(
    read('.github/workflows/ci.yaml').replace(
      /^jobs:\n/m,
      'jobs:\n  extra: # a job of its own\n    runs-on: ubuntu-24.04\n',
    ),
  );
  assert.deepEqual(unwaited(more), ['extra']);
});

test('every end-to-end script is in one leg of e2e', () => {
  assert.deepEqual(misplacedScripts(ci, e2eScripts), []);
  assert.deepEqual(misplacedScripts(ci, [...e2eScripts, 'forgotten']), ['forgotten']);
  const twice = structuredClone(ci);
  twice.jobs.e2e.strategy.matrix.scripts.push(e2eScripts[0]);
  assert.deepEqual(misplacedScripts(twice, e2eScripts), [e2eScripts[0]]);
});

test('no failure is passed over but in the places named here', () => {
  const found = [...files].flatMap(([path, file]) => passedOver(path, file));
  assert.deepEqual(found.toSorted(), [...MAY_FAIL].toSorted());

  const leg = structuredClone(ci);
  leg.jobs.e2e['continue-on-error'] = '${{ matrix.scripts == "pool api load" }}';
  assert.ok(passedOver('ci', leg).includes('ci: jobs.e2e'));
  const step = structuredClone(ci);
  step.jobs.e2e.steps.at(-1)['continue-on-error'] = true;
  assert.ok(passedOver('ci', step).includes('ci: jobs.e2e.steps[The stack end to end]'));
});

test('the images are loaded or built, whatever became of the artifact', () => {
  // A rerun after the artifact's day finds it gone (F284).
  const { steps } = files.get('.github/actions/load-images/action.yml').runs;
  assert.deepEqual(
    steps.map((step) => step.if),
    [undefined, "steps.download.outcome == 'success'", "steps.download.outcome != 'success'"],
  );
  assert.match(steps[1].run, /^just load-images$/m);
  const built = ci.jobs.images.steps.find((step) => step.run?.startsWith('just build-images')).run;
  assert.ok(steps[2].run.split('\n').includes(built), `${built} is not what is built instead`);
  // Under another name nothing would ever be found, and every job would
  // build the images itself, with a warning only.
  const uploaded = ci.jobs.images.steps.find((step) => step.uses?.startsWith('actions/upload-artifact@'));
  assert.equal(steps[0].with.name, uploaded.with.name);
  for (const job of ['image-checks', 'e2e']) {
    const uses = ci.jobs[job].steps.map((step) => step.uses);
    assert.ok(uses.includes('./.github/actions/load-images'), `${job} does not load the images`);
  }
});

test('no image leaves its job but those a release publishes (ADR 0008)', () => {
  assert.deepEqual(
    publishedImages,
    release.jobs.images.strategy.matrix.include.map(({ name }) => `${name}:dev`),
  );
  assert.match(read('justfile'), /^    docker save \{\{ published_images \}\} \|/m);
  assert.equal(read('justfile').match(/docker save/g).length, 1);
  // What a step calls instead of docker itself.
  for (const script of list('scripts').filter((name) => /\.(?:sh|mjs)$/.test(name))) {
    if (script === 'ci-workflow.test.mjs') continue;
    const text = read(`scripts/${script}`).replaceAll('\\\n', ' ');
    assert.ok(!TAKES_OUT.some((way) => way.test(text)), `scripts/${script}`);
  }
  for (const [path, file] of files) {
    // The release pushes the images of its matrix, compared above.
    const allowed =
      path === '.github/workflows/release.yaml'
        ? ['Build the image on this runner, for the scan', 'build']
        : [];
    assert.deepEqual(handedOn(file), allowed, path);
  }
  for (const run of [
    'docker save kage-browser-firefox:dev | zstd -o target/more.tar.zst',
    'docker image save \\\n  kage-browser-firefox:dev > firefox.tar',
    'docker buildx build --push --tag ghcr.io/x/kage-browser-firefox .',
    'docker compose --file deploy/compose.yaml push browser-firefox',
    'docker --log-level error save kage-browser-firefox:dev > firefox.tar',
    'docker buildx build --output type=registry,name=ghcr.io/x/firefox .',
    'docker buildx build --output=type=oci,dest=firefox.tar .',
    'docker build -o type=docker,dest=firefox.tar .',
    'docker buildx build --cache-to type=gha,mode=max .',
    'just published_images="kage-browser-firefox:dev" save-images',
    'just --set published_images kage-browser-firefox:dev save-images',
  ]) {
    assert.deepEqual(handedOn({ jobs: { scan: { steps: [{ run }] } } }), [run]);
    const input = { id: 'input', uses: 'someone/retry@v1', with: { command: run } };
    assert.deepEqual(handedOn({ jobs: { scan: { steps: [input] } } }), ['input']);
  }
});

test("the second generator's model stays in the build that fetched it (ADR 0019)", () => {
  // It is fetched into the Firefox image, which no release publishes and no
  // job saves (above), and into the machine a developer or a CI job sets up.
  const dockerfile = read('deploy/docker/sidecar.Dockerfile');
  const fetched = dockerfile.indexOf('fingerprint-generator/releases');
  const firefox = dockerfile.indexOf('\n    else \\\n');
  assert.ok(firefox > 0 && fetched > firefox, 'only the Firefox branch fetches it');
  assert.equal(dockerfile.match(/fingerprint-generator\/releases/g).length, 1);
  assert.doesNotMatch(dockerfile, /^COPY .*fpgen/m);
  const images = /^published_images := "(.*)"$/m.exec(read('justfile'))[1];
  assert.doesNotMatch(images, /firefox/);
  // No workflow names it: neither an artifact nor a cache may hold it.
  const workflows = readdirSync(new URL('../.github/workflows/', import.meta.url));
  const actions = readdirSync(new URL('../.github/actions/', import.meta.url));
  for (const file of [
    ...workflows.map((name) => `.github/workflows/${name}`),
    ...actions.map((name) => `.github/actions/${name}/action.yml`),
  ]) {
    assert.doesNotMatch(read(file), /fpgen|model-release|\/opt\b/i, file);
  }
  assert.doesNotMatch(read('justfile'), /fpgen|model-release/i);
  const tracked = execFileSync('git', ['ls-files'], {
    cwd: new URL('..', import.meta.url),
    encoding: 'utf8',
  });
  assert.doesNotMatch(tracked, /fingerprint-network|values\.(dat|json)|model-release/);
});

test("every part of the sidecar's suite is run by one job", () => {
  const config = read('sidecar/vitest.config.ts');
  assert.deepEqual(misplacedParts(ci, config), []);

  const without = structuredClone(ci);
  without.jobs['node-parity'].strategy.matrix.part.pop();
  assert.deepEqual(misplacedParts(without, config), ['print']);
  const twice = structuredClone(ci);
  twice.jobs['node-parity'].strategy.matrix.part.push('rest');
  assert.deepEqual(misplacedParts(twice, config), ['rest']);
  const more = config.replace("name: 'print'", "name: 'print' } }, { test: { name: 'extra'");
  assert.deepEqual(misplacedParts(ci, more), ['extra']);
  const split = config.replace('PARITY_PARTS = 2', 'PARITY_PARTS = 3');
  assert.deepEqual(misplacedParts(ci, split), ['parity-chromium-3', 'parity-firefox-3']);
});
