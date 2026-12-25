#!/usr/bin/env node
// Records in the SBOMs of the Rust crates and of the kage image what
// cargo-cyclonedx and syft cannot see (ADR 0022):
// btls-sys bundles BoringSSL, which Kage builds statically into the binary
// from the tree scripts/boringssl-source.sh derives, with Kage's patches. The
// btls-sys component of every SBOM that has one gains BoringSSL as a
// component of its own, under BoringSSL's licence, and both carry Kage's
// patches as their pedigree. So does http2, which Kage builds from the crate
// scripts/http2-source.sh derives, and which the tools take for a local one:
// its package URL is the published crate's.
//
//   node scripts/sbom-patched-crates.mjs target/sbom/*.cdx.json
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

/** BoringSSL's licence, as the LICENSE of the tree btls-sys 0.5.6 ships. */
export const BORINGSSL_LICENSE = 'Apache-2.0';

/** Kage's patches in a directory, as CycloneDX pedigree patches. */
export function kagePatches(directory) {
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

/** The SBOM with its btls-sys and http2 components annotated; how many there were of each. */
export function annotate(bom, patches) {
  const found = { 'btls-sys': 0, http2: 0 };
  const visit = (components) => {
    for (const component of components ?? []) {
      if (component.name === 'http2') {
        found.http2 += 1;
        component.purl = `pkg:cargo/http2@${component.version}`;
        component.pedigree = {
          patches: patches.http2,
          notes:
            'Built from the crate scripts/http2-source.sh derives: the crate as published with Kage\'s patches (ADR 0022).',
        };
      }
      if (component.name === 'btls-sys') {
        found['btls-sys'] += 1;
        const notes =
          'Built with BoringSSL from the tree scripts/boringssl-source.sh derives: the crate as published, the patches its build script applies, and Kage\'s (ADR 0022).';
        component.pedigree = { patches: patches['btls-sys'], notes };
        component.components = [
          ...(component.components ?? []).filter((inner) => inner.name !== 'boringssl'),
          {
            type: 'library',
            'bom-ref': `${component['bom-ref'] ?? component.name}#boringssl`,
            name: 'boringssl',
            version: `btls-sys-${component.version}`,
            description: 'BoringSSL as vendored in btls-sys, statically linked',
            licenses: [{ license: { id: BORINGSSL_LICENSE } }],
            pedigree: { patches: patches['btls-sys'], notes },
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
  const patches = {
    'btls-sys': kagePatches('patches/boringssl'),
    http2: kagePatches('patches/http2'),
  };
  const total = { 'btls-sys': 0, http2: 0 };
  for (const file of process.argv.slice(2)) {
    const bom = JSON.parse(readFileSync(file, 'utf8'));
    const found = annotate(bom, patches);
    for (const name of Object.keys(total)) total[name] += found[name];
    if (found['btls-sys'] + found.http2 > 0) {
      writeFileSync(file, `${JSON.stringify(bom, null, 2)}\n`);
    }
  }
  for (const [name, count] of Object.entries(total)) {
    if (count === 0) {
      console.error(`sbom-patched-crates: no SBOM names ${name}`);
      process.exit(1);
    }
    console.log(`sbom-patched-crates: ${count} ${name} components annotated`);
  }
}
