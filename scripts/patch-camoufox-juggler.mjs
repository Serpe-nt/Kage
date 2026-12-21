#!/usr/bin/env node
// Takes out the two statements of the pinned Camoufox build's driver that
// keep every page focused and active (ADR 0021, F282), as ADR 0010 once
// took four statements out of the build before.
//
//   node scripts/patch-camoufox-juggler.mjs <camoufox directory> \
//       --from <sha256 of the build's omni.ja> --to <sha256 after the change>
//   node scripts/patch-camoufox-juggler.mjs <camoufox directory> --to <sha256> --check
//
// The driver inside the browser (Juggler) sets `docShell.overrideHasFocus`
// and `docShell.forceActiveState` on every top-level page as it starts, in
// `modules/juggler/content/main.js`, attached or not. A page then reads
// `document.hasFocus()` true and `visibilityState` `visible` all along, and
// hears no `blur` and no `visibilitychange` while another tab is in front
// of it; a person's Firefox tells it both (spec §10.5, measured on a stock
// Firefox 156.0.1). Both statements are taken out; nothing else changes.
//
// `omni.ja` is a zip archive and this entry is stored in it uncompressed.
// The statements are replaced by text of the same length, so every offset
// in the archive stays what it was, and the entry's CRC-32 is written anew
// in its two places. Nothing is repacked.
//
// The tool only ever turns the one pinned archive into the one pinned
// result. Any other input is refused, so it cannot outlive the build it
// was written for: at the next Camoufox bump it refuses the new archive,
// which is the reminder to measure that build and to write the change for
// it, or to delete this file and its two checksums
// (docs/runbooks/engine-firefox.md). With `--check` it changes nothing and
// says whether the archive is the changed one.
import { createHash } from 'node:crypto';
import { chmodSync, readFileSync, renameSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { crc32 } from 'node:zlib';

const ENTRY = 'modules/juggler/content/main.js';

/** What is replaced, how often it occurs, and the statement that takes its place. */
const EDITS = [
  {
    needle: 'docShell.overrideHasFocus = true;',
    statement: 'void 0;',
    note: 'Kage: real focus',
    count: 1,
  },
  {
    needle: 'docShell.forceActiveState = true;',
    statement: 'void 0;',
    note: 'Kage: real activity',
    count: 1,
  },
];

const fail = (message) => {
  console.error(`error: ${message}`);
  process.exit(1);
};

const sha256 = (buffer) => createHash('sha256').update(buffer).digest('hex');

/** The statement and a comment, padded to the length of what they replace. */
function sameLength(edit) {
  const room = edit.needle.length - edit.statement.length - ' /*  */'.length;
  if (room < edit.note.length) {
    throw new Error(`no room for the note in place of: ${edit.needle}`);
  }
  return `${edit.statement} /* ${edit.note.padEnd(room, ' ')} */`;
}

/** Finds a stored entry: where its data and its two checksums are. */
function locate(archive, name) {
  // The end-of-central-directory record, searched from the end.
  let end = archive.length - 22;
  while (end >= 0 && archive.readUInt32LE(end) !== 0x06054b50) {
    end -= 1;
  }
  if (end < 0) {
    throw new Error('the archive has no end-of-central-directory record');
  }
  let at = archive.readUInt32LE(end + 16);
  for (let index = archive.readUInt16LE(end + 10); index > 0; index -= 1) {
    if (archive.readUInt32LE(at) !== 0x02014b50) {
      throw new Error(`the central directory is broken at offset ${at}`);
    }
    const nameLength = archive.readUInt16LE(at + 28);
    if (archive.toString('latin1', at + 46, at + 46 + nameLength) === name) {
      const local = archive.readUInt32LE(at + 42);
      const size = archive.readUInt32LE(at + 24);
      if (archive.readUInt16LE(at + 10) !== 0 || archive.readUInt32LE(at + 20) !== size) {
        throw new Error(`${name} is compressed in this archive`);
      }
      if ((archive.readUInt16LE(at + 8) & 0x08) !== 0) {
        throw new Error(`${name} keeps its checksum behind its data in this archive`);
      }
      if (archive.readUInt32LE(local) !== 0x04034b50) {
        throw new Error(`${name} has no local header`);
      }
      const data =
        local + 30 + archive.readUInt16LE(local + 26) + archive.readUInt16LE(local + 28);
      return { data, size, centralCrc: at + 16, localCrc: local + 14 };
    }
    at += 46 + nameLength + archive.readUInt16LE(at + 30) + archive.readUInt16LE(at + 32);
  }
  throw new Error(`the archive has no ${name}`);
}

/**
 * The archive with the two statements taken out, as a new buffer.
 *
 * @throws when the entry is not what the pinned build holds.
 */
function patch(original) {
  const archive = Buffer.from(original);
  const entry = locate(archive, ENTRY);
  const before = archive.subarray(entry.data, entry.data + entry.size);
  const stored = archive.readUInt32LE(entry.centralCrc);
  if (crc32(before) !== stored || archive.readUInt32LE(entry.localCrc) !== stored) {
    throw new Error(`${ENTRY} does not match its checksum`);
  }
  let text = before.toString('latin1');
  for (const edit of EDITS) {
    const parts = text.split(edit.needle);
    if (parts.length - 1 !== edit.count) {
      throw new Error(
        `expected ${edit.count} of "${edit.needle}" in ${ENTRY}, found ${parts.length - 1}`,
      );
    }
    text = parts.join(sameLength(edit));
  }
  const after = Buffer.from(text, 'latin1');
  if (after.length !== entry.size) {
    throw new Error('the entry changed its size');
  }
  after.copy(archive, entry.data);
  const checksum = crc32(after);
  archive.writeUInt32LE(checksum, entry.centralCrc);
  archive.writeUInt32LE(checksum, entry.localCrc);
  return archive;
}

function main(argv) {
  const [directory, ...rest] = argv;
  const option = (name) => {
    const index = rest.indexOf(`--${name}`);
    return index >= 0 ? rest[index + 1] : undefined;
  };
  const from = option('from');
  const to = option('to');
  const check = rest.includes('--check');
  if (directory === undefined || to === undefined || (!check && from === undefined)) {
    fail(
      'usage: patch-camoufox-juggler.mjs <camoufox directory> --from <sha256> --to <sha256> [--check]',
    );
  }
  const file = path.join(directory, 'omni.ja');
  let archive;
  try {
    archive = readFileSync(file);
  } catch (error) {
    fail(`cannot read ${file}: ${error.message}`);
  }
  const found = sha256(archive);
  if (found === to) {
    console.log(`${file} has the driver's focus change already (${to})`);
    return;
  }
  if (check) {
    fail(`${file} is ${found}, not the build with the driver's focus change (${to})`);
  }
  if (found !== from) {
    fail(
      `${file} is ${found}: neither the pinned build's archive (${from}) nor the changed one (${to}). This tool changes the pinned build only.`,
    );
  }
  let patched;
  try {
    patched = patch(archive);
  } catch (error) {
    fail(error.message);
  }
  const result = sha256(patched);
  if (result !== to) {
    fail(`the change gave ${result}, the pin says ${to}: nothing was written`);
  }
  // Written beside the archive and moved over it, so that a browser never
  // finds half an archive.
  // It keeps the archive's mode whatever the umask (a root's under sudo).
  const beside = `${file}.kage-${process.pid}`;
  const { mode } = statSync(file);
  writeFileSync(beside, patched, { mode });
  chmodSync(beside, mode);
  renameSync(beside, file);
  console.log(`${file}: the driver's focus change applied (${from} -> ${to})`);
}

// Always the command: a guard on the script's own path would let a symbolic
// link to it end without a word and without the change.
main(process.argv.slice(2));
