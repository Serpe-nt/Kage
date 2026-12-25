import assert from 'node:assert/strict';
import { test } from 'node:test';

import { BORINGSSL_LICENSE, annotate, kagePatches } from './sbom-patched-crates.mjs';

test('the patches are the files in a directory of patches/, as diffs', () => {
  for (const directory of ['patches/boringssl', 'patches/http2']) {
    const patches = kagePatches(directory);
    assert.ok(patches.length > 0);
    for (const patch of patches) {
      assert.equal(patch.type, 'unofficial');
      assert.ok(patch.diff.url.startsWith(`${directory}/`));
      assert.match(patch.diff.text.content, /^diff --git /m);
    }
  }
});

test('http2 gains the patches and the package URL of the published crate', () => {
  const local = 'pkg:cargo/http2@0.5.20?download_url=file:///kage/.http2/x';
  const bom = { components: [{ name: 'http2', version: '0.5.20', purl: local }] };
  const patches = [{ type: 'unofficial', diff: { url: 'patches/http2/x.patch' } }];
  assert.deepEqual(annotate(bom, { 'btls-sys': [], http2: patches }), { 'btls-sys': 0, http2: 1 });
  const [http2] = bom.components;
  assert.equal(http2.purl, 'pkg:cargo/http2@0.5.20');
  assert.deepEqual(http2.pedigree.patches, patches);
});

test('btls-sys gains BoringSSL with its licence and the patches, once', () => {
  const bom = {
    components: [
      { name: 'wreq', version: '0.16.1' },
      {
        name: 'btls',
        version: '0.5.6',
        components: [{ name: 'btls-sys', version: '0.5.6', 'bom-ref': 'ref#btls-sys@0.5.6' }],
      },
    ],
  };
  const patches = [{ type: 'unofficial', diff: { url: 'patches/boringssl/x.patch' } }];
  const all = { 'btls-sys': patches, http2: [] };
  assert.deepEqual(annotate(bom, all), { 'btls-sys': 1, http2: 0 });
  // A second run replaces what the first added.
  assert.deepEqual(annotate(bom, all), { 'btls-sys': 1, http2: 0 });
  const sys = bom.components[1].components[0];
  assert.deepEqual(sys.pedigree.patches, patches);
  assert.equal(sys.components.length, 1);
  const [boringssl] = sys.components;
  assert.equal(boringssl.name, 'boringssl');
  assert.equal(boringssl['bom-ref'], 'ref#btls-sys@0.5.6#boringssl');
  assert.deepEqual(boringssl.licenses, [{ license: { id: BORINGSSL_LICENSE } }]);
  assert.deepEqual(boringssl.pedigree.patches, patches);
  assert.equal(bom.components[0].pedigree, undefined);
});

test('an SBOM without either is left alone', () => {
  const bom = { components: [{ name: 'serde', version: '1.0.0' }] };
  assert.deepEqual(annotate(bom, { 'btls-sys': [], http2: [] }), { 'btls-sys': 0, http2: 0 });
  assert.deepEqual(bom, { components: [{ name: 'serde', version: '1.0.0' }] });
});
