#!/usr/bin/env node
// Lets a Kage image trust the outside of a closed world. Kage's clients trust
// the public authorities, which are compiled in, and for its lookups there is
// no setting to add one. So in a copy of the binary one of them is taken out
// and an authority of this run's own, of the very same length, put in its place.
// Not a byte beside it changes.
//
//   node root.mjs <folder> <binary> ...   makes ca.pem, leaf.pem and leaf.key in the
//                                         folder once, and changes each binary in place
import { execFileSync } from 'node:child_process';
import { X509Certificate } from 'node:crypto';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { NAMES } from './names.mjs';

const REPLACED = 'ISRG Root X1';
const [folder, ...binaries] = process.argv.slice(2);
const openssl = (...args) => execFileSync('openssl', args, { cwd: folder, stdio: ['ignore', 'pipe', 'pipe'] });

/** Where the certificate that is replaced lies in a binary. */
function places(bytes) {
  const found = [];
  for (let at = bytes.indexOf(REPLACED); at >= 0; at = bytes.indexOf(REPLACED, at + 1)) {
    for (let start = at; start > at - 200 && start >= 0; start -= 1) {
      if (bytes[start] !== 0x30 || bytes[start + 1] !== 0x82) continue;
      const length = bytes.readUInt16BE(start + 2) + 4;
      try {
        const one = new X509Certificate(bytes.subarray(start, start + length));
        if (one.subject === one.issuer && one.subject.includes(`CN=${REPLACED}`) && !found.some((other) => other.start === start)) found.push({ start, length });
      } catch {
        // No certificate begins here.
      }
    }
  }
  return found;
}

function authority(length) {
  openssl('genrsa', '-out', 'ca.key', '2048');
  let filler = 400;
  for (let round = 0; round < 10; round += 1) {
    writeFileSync(`${folder}/ca.cnf`, `[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=Kage QA Outside Root\n[ext]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\nnsComment=${'x'.repeat(filler)}\n`);
    openssl('req', '-x509', '-new', '-config', 'ca.cnf', '-key', 'ca.key', '-sha256', '-days', '300', '-set_serial', '4711', '-out', 'ca.pem');
    const size = new X509Certificate(readFileSync(`${folder}/ca.pem`)).raw.length;
    if (size === length) return;
    filler += length - size;
  }
  throw new Error(`no authority of ${String(length)} bytes`);
}

function leaf() {
  const names = NAMES.map((name) => `DNS:${name.startsWith('.') ? '*' : ''}${name}`).join(',');
  writeFileSync(`${folder}/leaf.cnf`, `[req]\ndistinguished_name=dn\nprompt=no\n[dn]\nCN=example.org\n[ext]\nbasicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=${names}\n`);
  openssl('req', '-new', '-newkey', 'rsa:2048', '-nodes', '-config', 'leaf.cnf', '-keyout', 'leaf.key', '-out', 'leaf.csr');
  openssl('x509', '-req', '-in', 'leaf.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key', '-set_serial', '4712', '-days', '200', '-sha256', '-extfile', 'leaf.cnf', '-extensions', 'ext', '-out', 'leaf.pem');
}

for (const binary of binaries) {
  const bytes = readFileSync(binary);
  const found = places(bytes);
  if (found.length === 0) throw new Error(`${REPLACED} is not in ${binary}`);
  if (!existsSync(`${folder}/leaf.pem`)) {
    authority(found[0].length);
    leaf();
  }
  const ours = new X509Certificate(readFileSync(`${folder}/ca.pem`)).raw;
  for (const { start, length } of found) {
    if (length !== ours.length) throw new Error(`${REPLACED} has another length in ${binary}`);
    ours.copy(bytes, start);
  }
  writeFileSync(binary, bytes);
  console.log(`${binary}: ${String(found.length)} time(s) ${String(ours.length)} bytes changed`);
}
