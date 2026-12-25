// Every build of Kage builds the http2 and the BoringSSL tree that
// scripts/http2-source.sh and scripts/boringssl-source.sh derive (ADR 0022). A
// build without them fails; these tests keep a recipe, a workflow or the image
// from forgetting to derive them first, and `.cargo/config.toml` from naming
// ones that are out of date.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname } from 'node:path';
import { test } from 'node:test';

const root = new URL('../', import.meta.url);
const read = (path) => readFileSync(new URL(path, root), 'utf8');
/** The lines of a script or recipe that are no comments. */
const code = (text) =>
  text
    .split('\n')
    .filter((line) => !/^\s*(#|\/\/)/.test(line))
    .join('\n');
/** Whether a text runs a cargo command that compiles the workspace. */
const compiles = (text) =>
  /\bcargo (auditable )?(build|check|clippy|run|test|llvm-cov|mutants|sqlx prepare)\b/.test(
    code(text),
  );

/** The recipes of the justfile: name, dependencies and body. */
function recipes() {
  const found = [];
  for (const line of read('justfile').split('\n')) {
    const header = /^([a-z][\w-]*)((?: [^:=]*(?:="[^"]*")?)*):(?!=)(.*)$/.exec(line);
    if (header) found.push({ name: header[1], needs: header[3].split(/\s+/), body: '' });
    else if (/^\s+\S/.test(line) && found.length > 0) found.at(-1).body += `${line}\n`;
  }
  return found;
}

/** What a recipe runs: its body and the shell scripts it names. */
function runs({ body }) {
  const scripts = [...code(body).matchAll(/\b((?:scripts|tests)\/[\w./-]+\.sh)\b/g)].flatMap(
    // The live suite's run.sh starts the scripts next to it.
    ([, path]) =>
      path.startsWith('tests/live/')
        ? readdirSync(new URL(`${dirname(path)}/`, root))
            .filter((name) => name.endsWith('.sh'))
            .map((name) => `${dirname(path)}/${name}`)
        : [path],
  );
  return [body, ...scripts.map(read)];
}

test('every recipe that compiles Rust derives the patched crates first', () => {
  const compiling = recipes().filter((recipe) => runs(recipe).some(compiles));
  const names = compiling.map(({ name }) => name);
  for (const known of ['lint-rust', 'test-rust', 'cov-rust', 'mutants', 'mutants-diff', 'sqlx-check', 'test-live']) {
    assert.ok(names.includes(known), `${known} is not seen to compile: ${names}`);
  }
  assert.deepEqual(
    compiling.filter(({ needs }) => !needs.includes('patched-crates')).map(({ name }) => name),
    [],
  );
});

test('no workflow or action compiles Rust but through just', () => {
  const files = [
    ...readdirSync(new URL('.github/workflows/', root)).map((name) => `.github/workflows/${name}`),
    ...readdirSync(new URL('.github/actions/', root)).map(
      (name) => `.github/actions/${name}/action.yml`,
    ),
  ];
  assert.deepEqual(files.filter((file) => compiles(read(file))), []);
});

test('the image derives the patched crates before it builds', () => {
  const dockerfile = code(read('deploy/docker/kage.Dockerfile'));
  for (const script of ['http2-source.sh', 'boringssl-source.sh']) {
    const derive = dockerfile.indexOf(`&& scripts/${script}`);
    assert.ok(derive > 0, script);
    assert.ok(derive < dockerfile.indexOf('cargo auditable build'), script);
  }
  assert.ok(!compiles(read('deploy/docker/sidecar.Dockerfile')));
});

test('cargo builds the http2 of the current lockfile, script and patches', () => {
  const [, version] = /name = "http2"\nversion = "([^"]+)"/.exec(read('Cargo.lock'));
  const hash = createHash('sha256').update(read('scripts/http2-source.sh'));
  for (const name of readdirSync(new URL('patches/http2/', root)).sort()) {
    hash.update(read(`patches/http2/${name}`));
  }
  // As `scripts/http2-source.sh --path` prints it. Cargo takes an override of
  // another version, or of an older patch, without a word.
  const path = `.http2/http2-${version}-${hash.digest('hex').slice(0, 16)}`;
  assert.match(read('.cargo/config.toml'), new RegExp(`^paths = \\["${path}"\\]$`, 'm'));
});
