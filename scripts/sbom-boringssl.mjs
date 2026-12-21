#!/usr/bin/env node
// Records in the SBOMs of the Rust crates and of the kage image what
// cargo-cyclonedx and syft cannot see (ADR 0022):
// btls-sys bundles BoringSSL, which Kage builds statically into the binary
// from the tree scripts/boringssl-source.sh derives, with Kage's patches. The
// btls-sys component of every SBOM that has one gains BoringSSL as a
// component of its own, under BoringSSL's licence, and both carry Kage's
// patches as their pedigree.
//
//   node scripts/sbom-boringssl.mjs target/sbom/*.cdx.json
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

/** BoringSSL's licence, as the LICENSE of the tree btls-sys 0.5.6 ships. */
export const BORINGSSL_LICENSE = 'Apache-2.0';

/** Kage's patches to BoringSSL, as CycloneDX pedigree patches. */
export function kagePatches(directory = 'patches/boringssl') {
  return readdirSync(directory)
    .filter((name) => name.endsWith('.patch'))
    .sort()
    .map((name) => ({
      type: 'unofficial',
      diff: {
        text: { contentType: 'text/x-diff', content: readFileSync(join(directory, name), 'utf8') },
        url: `${directory}/${name}`,
      },
    }));
}

/** The SBOM with its btls-sys components annotated; how many there were. */
export function annotate(bom, patches) {
  let found = 0;
  const visit = (components) => {
    for (const component of components ?? []) {
      if (component.name === 'btls-sys') {
        found += 1;
        const notes =
          'Built with BoringSSL from the tree scripts/boringssl-source.sh derives: the crate as published, the patches its build script applies, and Kage\'s (ADR 0022).';
        component.pedigree = { patches, notes };
        component.components = [
          ...(component.components ?? []).filter((inner) => inner.name !== 'boringssl'),
          {
            type: 'library',
            'bom-ref': `${component['bom-ref'] ?? component.name}#boringssl`,
            name: 'boringssl',
            version: `btls-sys-${component.version}`,
            description: 'BoringSSL as vendored in btls-sys, statically linked',
            licenses: [{ license: { id: BORINGSSL_LICENSE } }],
            pedigree: { patches, notes },
          },
        ];
      }
      visit(component.components?.filter((inner) => inner.name !== 'boringssl'));
    }
  };
  visit(bom.components);
  return found;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const patches = kagePatches();
  let total = 0;
  for (const file of process.argv.slice(2)) {
    const bom = JSON.parse(readFileSync(file, 'utf8'));
    const found = annotate(bom, patches);
    if (found > 0) {
      writeFileSync(file, `${JSON.stringify(bom, null, 2)}\n`);
      total += found;
    }
  }
  if (total === 0) {
    console.error('sbom-boringssl: no SBOM names btls-sys');
    process.exit(1);
  }
  console.log(`sbom-boringssl: ${total} btls-sys components annotated`);
}
