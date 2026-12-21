import assert from 'node:assert/strict';
import { test } from 'node:test';

import { BORINGSSL_LICENSE, annotate, kagePatches } from './sbom-boringssl.mjs';

test('the patches are the files in patches/boringssl, as diffs', () => {
  const patches = kagePatches();
  assert.ok(patches.length > 0);
  for (const patch of patches) {
    assert.equal(patch.type, 'unofficial');
    assert.match(patch.diff.url, /^patches\/boringssl\/.+\.patch$/);
    assert.match(patch.diff.text.content, /^diff --git /m);
  }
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
  assert.equal(annotate(bom, patches), 1);
  // A second run replaces what the first added.
  assert.equal(annotate(bom, patches), 1);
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

test('an SBOM without btls-sys is left alone', () => {
  const bom = { components: [{ name: 'serde', version: '1.0.0' }] };
  assert.equal(annotate(bom, []), 0);
  assert.deepEqual(bom, { components: [{ name: 'serde', version: '1.0.0' }] });
});
