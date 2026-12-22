#!/usr/bin/env node
// Gives the pages of the pinned Camoufox build the focus a person's Firefox
// gives them (ADR 0021, F282): two statements of its driver are taken out
// and one is added, as ADR 0010 once took four out of the build before.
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
// Firefox 156.0.1). Both statements are taken out.
//
// The focus being real, the page must have it back from a window it opened.
// Camoufox's own binary lets the page of a window that just opened take it
// though no window manager made that window the active one, and the window
// before then forgets what had the focus in it: raising it gives the focus
// to nothing. `activateAndRun` in `modules/juggler/TargetRegistry.js`, which
// puts a tab in front, therefore gives the focus to the tab's browser too,
// as `newPage` does. Nothing else changes.
//
// `omni.ja` is a zip archive and both entries are stored in it uncompressed.
// What is replaced keeps its length (the added statement takes the room of a
// comment), so every offset in the archive stays what it was, and each
// entry's CRC-32 is written anew in its two places. Nothing is repacked.
//
// The tool only ever turns the one pinned archive into the one pinned
// result. Any other input is refused, so it cannot outlive the build it
// was written for: at the next Camoufox bump it refuses the new archive,
// which is the reminder to measure that build and to write the change for
// it, or to delete this file and its two checksums
// (docs/runbooks/engine-firefox.md). With `--check` it changes nothing and
// says whether the archive is the changed one.
import { createHash } from 'node:crypto';
import { chmodSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { crc32 } from 'node:zlib';

const MAIN = 'modules/juggler/content/main.js';
const REGISTRY = 'modules/juggler/TargetRegistry.js';

const ACTIVATION = `    const result = globalTabAndWindowActivationChain.then(async () => {
      this._window.focus();
`;

/**
 * What is replaced in which entry, how often it occurs there, and what takes
 * its place, around a note that is padded to keep the length.
 */
const EDITS = [
  {
    entry: MAIN,
    needle: 'docShell.overrideHasFocus = true;',
    with: (note) => `void 0; /* ${note} */`,
    note: 'Kage: real focus',
    count: 1,
  },
  {
    entry: MAIN,
    needle: 'docShell.forceActiveState = true;',
    with: (note) => `void 0; /* ${note} */`,
    note: 'Kage: real activity',
    count: 1,
  },
  {
    entry: REGISTRY,
    needle: `    // Serialize all tab-switching commands per tabbed browser
    // to disallow concurrent tab switching.
${ACTIVATION}`,
    with: (note) => `    // ${note}
${ACTIVATION}      this._linkedBrowser.focus();
`,
    note: 'One tab switch at a time. Kage: and the page has the focus.',
    count: 1,
  },
];

const fail = (message) => {
  console.error(`error: ${message}`);
  process.exit(1);
};

const sha256 = (buffer) => createHash('sha256').update(buffer).digest('hex');

/** What takes the needle's place, its note padded to the needle's length. */
function sameLength(edit) {
  const room = edit.needle.length - edit.with('').length;
  if (room < edit.note.length) {
    throw new Error(`no room for the note in place of: ${edit.needle}`);
  }
  return edit.with(edit.note.padEnd(room, ' '));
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
 * Changes one entry in place.
 *
 * @throws when the entry is not what the pinned build holds.
 */
function change(archive, name) {
  const entry = locate(archive, name);
  const before = archive.subarray(entry.data, entry.data + entry.size);
  const stored = archive.readUInt32LE(entry.centralCrc);
  if (crc32(before) !== stored || archive.readUInt32LE(entry.localCrc) !== stored) {
    throw new Error(`${name} does not match its checksum`);
  }
  let text = before.toString('latin1');
  for (const edit of EDITS.filter((each) => each.entry === name)) {
    const parts = text.split(edit.needle);
    if (parts.length - 1 !== edit.count) {
      throw new Error(
        `expected ${edit.count} of "${edit.needle}" in ${name}, found ${parts.length - 1}`,
      );
    }
    text = parts.join(sameLength(edit));
  }
  const after = Buffer.from(text, 'latin1');
  if (after.length !== entry.size) {
    throw new Error(`${name} changed its size`);
  }
  after.copy(archive, entry.data);
  const checksum = crc32(after);
  archive.writeUInt32LE(checksum, entry.centralCrc);
  archive.writeUInt32LE(checksum, entry.localCrc);
}

/**
 * The archive with the driver's focus change, as a new buffer.
 *
 * @throws when an entry is not what the pinned build holds.
 */
function patch(original) {
  const archive = Buffer.from(original);
  for (const name of new Set(EDITS.map((edit) => edit.entry))) {
    change(archive, name);
  }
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
  try {
    writeFileSync(beside, patched, { mode });
    chmodSync(beside, mode);
    renameSync(beside, file);
  } catch (error) {
    rmSync(beside, { force: true });
    fail(`cannot write ${file}: ${error.message}`);
  }
  console.log(`${file}: the driver's focus change applied (${from} -> ${to})`);
}

// Always the command: a guard on the script's own path would let a symbolic
// link to it end without a word and without the change.
main(process.argv.slice(2));
