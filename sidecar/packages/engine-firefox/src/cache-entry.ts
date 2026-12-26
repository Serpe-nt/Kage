import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { open } from 'node:fs/promises';
import path from 'node:path';
import type { Transform } from 'node:stream';
import {
  createBrotliDecompress,
  createGunzip,
  createInflate,
  createInflateRaw,
  createZstdDecompress,
} from 'node:zlib';

import type { Made } from './answer-log.js';

/** One header line. */
interface Line {
  readonly name: string;
  readonly value: string;
}

/** The size of a chunk of an entry's data: its metadata holds a hash of each (`kChunkSize`). */
const CHUNK = 256 * 1024;

/** The metadata versions whose header this reads: Firefox 156 writes 4. */
const VERSIONS = new Set([2, 3, 4]);

/**
 * The most metadata read of an entry besides its chunk hashes: Firefox's own
 * bound on an entry's metadata is far below it (its key, the response head
 * and a few elements).
 */
const MAX_METADATA = 1024 * 1024;

/**
 * A value as Firefox writes it into the suffix of a key
 * (`OriginAttributes::CreateSuffix`, `URLParams::Serialize`): letters,
 * digits and `-._` as they are, a space as `+`, every other byte of its
 * UTF-8 percent-encoded in upper-case hex (`*` too).
 */
function suffixValue(value: string): string {
  let out = '';
  for (const byte of Buffer.from(value, 'utf8')) {
    const char = String.fromCharCode(byte);
    out += /[A-Za-z0-9._-]/.test(char)
      ? char
      : char === ' '
        ? '+'
        : `%${byte.toString(16).toUpperCase().padStart(2, '0')}`;
  }
  return out;
}

/**
 * The partition key of a top-level document of `site` (`(scheme,site)`),
 * as it stands in a cache key: the colons of an IPv6 literal written as `+`
 * first (`kSanitizedChar`), then the whole as a value of the key's suffix.
 */
const partitionKey = (scheme: string, site: string) =>
  suffixValue(`(${scheme},${site.replaceAll(':', '+')})`);

/**
 * The keys under which Firefox's HTTP cache may hold the top-level document
 * at `url`: partitioned by the site of the document itself (network
 * partitioning, `O^partitionKey=(scheme,site),:url`), the site being one of
 * the host's own suffixes, longest first; and unpartitioned. `url` is the
 * address as Firefox gave it (the driver's), used as it is but for its
 * fragment: Firefox's spelling of an address is not always the one a URL
 * parser here writes (a quote in a query). Each key is looked up by its file
 * name and confirmed by the key the entry holds.
 *
 * Measured on Camoufox 156 (F226): the port is never part of the site, on a
 * name or an IP literal, its default or another; a host with no dot and a
 * host that is a public suffix itself are their own site; an IP literal is
 * its own site, an IPv6 one in its brackets, its colons written `+`
 * (`%5Bfd00%2B%2B1%5D`).
 */
export function cacheKeys(url: string): string[] {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return [];
  }
  const address = url.split('#')[0] ?? url;
  const scheme = parsed.protocol.replace(/:$/, '');
  const labels = parsed.hostname.split('.');
  const numeric = /^[\d.]+$/.test(parsed.hostname) || parsed.hostname.startsWith('[');
  const sites = numeric
    ? [parsed.hostname]
    : labels.map((_, index) => labels.slice(index).join('.')).filter((site) => site !== '');
  return [
    ...sites.map((site) => `O^partitionKey=${partitionKey(scheme, site)},:${address}`),
    `:${address}`,
  ];
}

/**
 * The keys under which the cache may hold what a script of the page at
 * `shown` (the address of its tab) asked `url` for: partitioned by the site
 * of that page, whatever site answered, and marked where the request took no
 * cookies along (`a,`) and where it went to another site (`~FETCH,`).
 * Measured on Camoufox 156. A `POST` has a number of the browser's in its
 * key, which nothing outside it knows.
 */
export function answerKeys(url: string, shown: string): string[] {
  const address = url.split('#')[0] ?? url;
  return cacheKeys(shown)
    .slice(0, -1)
    .map((key) => key.slice(0, key.indexOf(',:') + 1))
    .flatMap((site) =>
      ['', 'a,', '~FETCH,', 'a,~FETCH,'].map((mark) => `${site}${mark}:${address}`),
    );
}

/** The file of an entry: the SHA-1 of its key, in upper-case hex (`CacheFileUtils`). */
export function entryFileName(key: string): string {
  return createHash('sha1').update(key, 'latin1').digest('hex').toUpperCase();
}

/** A cache entry: how long its data is, and what tells which answer it is of. */
export interface Entry extends Made {
  readonly length: number;
}

/** The response head an entry's elements hold: names and values, each ended by a zero byte. */
function headIn(elements: string): Line[] {
  const parts = elements.split('\0');
  for (let at = 0; at + 1 < parts.length; at += 2) {
    if (parts[at] === 'response-head') {
      return (parts[at + 1] ?? '')
        .split('\r\n')
        .slice(1)
        .filter((line) => line.includes(':'))
        .map((line) => ({
          name: line.slice(0, line.indexOf(':')),
          value: line.slice(line.indexOf(':') + 1),
        }));
    }
  }
  return [];
}

/**
 * The cache entry in `file` when it holds `key`; `null` when the file is
 * not there, is not an entry of this format, or holds another key. An entry
 * is its data, then its metadata, then the offset of the metadata (32 bits,
 * big-endian), which is the data's length; the metadata is a hash, one 16-bit
 * hash per chunk of data, then its
 * header (version, fetch count, last fetched, last modified, frecency,
 * expiration, key size, flags), then the key and its elements. Every read is
 * checked for what it got, and the metadata is read only up to a bound.
 */
export async function entryIn(file: string, key: string): Promise<Entry | null> {
  const handle = await open(file, 'r').catch(() => null);
  if (handle === null) {
    return null;
  }
  try {
    const { size, birthtimeMs } = await handle.stat();
    if (size < 4) {
      return null;
    }
    const tail = Buffer.alloc(4);
    if ((await handle.read(tail, 0, 4, size - 4)).bytesRead !== 4) {
      return null;
    }
    const length = tail.readUInt32BE(0);
    if (length > size - 4) {
      return null;
    }
    const header = 4 + Math.ceil(length / CHUNK) * 2;
    const metaLength = size - 4 - length;
    if (metaLength < header + 32 || metaLength > header + MAX_METADATA) {
      return null;
    }
    const meta = Buffer.alloc(metaLength);
    if ((await handle.read(meta, 0, metaLength, length)).bytesRead !== metaLength) {
      return null;
    }
    const keySize = meta.readUInt32BE(header + 24);
    if (
      !VERSIONS.has(meta.readUInt32BE(header)) ||
      metaLength < header + 32 + keySize ||
      meta.toString('latin1', header + 32, header + 32 + keySize) !== key
    ) {
      return null;
    }
    return {
      length,
      head: headIn(meta.toString('latin1', header + 32 + keySize + 1)),
      born: birthtimeMs,
    };
  } finally {
    await handle.close();
  }
}

/** The length of the data of the cache entry in `file` when it holds `key`; else `null`. */
export const entryLength = async (file: string, key: string): Promise<number | null> =>
  (await entryIn(file, key))?.length ?? null;

/** The content codings undone, the ones Firefox asks for (`gzip, deflate, br, zstd`). */
export type Coding = 'gzip' | 'deflate' | 'deflate-raw' | 'br' | 'zstd';

/** The codings of a `Content-Encoding`, last applied first; `null` for one this cannot undo. */
export function codingsOf(encoding: string | null): Coding[] | null {
  const codings: Coding[] = [];
  for (const raw of (encoding ?? '').split(',').reverse()) {
    const coding = raw.trim().toLowerCase();
    if (coding === '' || coding === 'identity') {
      continue;
    }
    if (coding === 'gzip' || coding === 'x-gzip') {
      codings.push('gzip');
    } else if (coding === 'deflate' || coding === 'br' || coding === 'zstd') {
      codings.push(coding);
    } else {
      // A compression dictionary's (`dcb`, `dcz`) or any other.
      return null;
    }
  }
  return codings;
}

const decoder = (coding: Coding): Transform => {
  switch (coding) {
    case 'gzip':
      return createGunzip();
    case 'deflate':
      return createInflate();
    case 'deflate-raw':
      return createInflateRaw();
    case 'br':
      return createBrotliDecompress();
    case 'zstd':
      return createZstdDecompress();
  }
};

/**
 * The first `limit` bytes of the entry's data (`length` bytes at the start
 * of `file`) with `codings` undone, read and decoded as a stream, off the
 * event loop's critical path; reading stops once `limit` bytes came out.
 * Rejects where the data does not decode.
 */
function streamed(
  file: string,
  length: number,
  codings: readonly Coding[],
  limit: number,
  signal?: AbortSignal,
): Promise<Buffer> {
  return new Promise<Buffer>((resolve, reject) => {
    if (length === 0) {
      resolve(Buffer.alloc(0));
      return;
    }
    const stages: NodeJS.ReadableStream[] = [createReadStream(file, { start: 0, end: length - 1 })];
    for (const coding of codings) {
      const next = decoder(coding);
      const last = stages[stages.length - 1];
      last?.pipe(next);
      stages.push(next);
    }
    const chunks: Buffer[] = [];
    let got = 0;
    let done = false;
    const stop = (error: Error | null) => {
      if (done) {
        return;
      }
      done = true;
      signal?.removeEventListener('abort', gaveUp);
      for (const stage of stages) {
        (stage as NodeJS.ReadableStream & { destroy(): void }).destroy();
      }
      if (error === null) {
        resolve(Buffer.concat(chunks).subarray(0, limit));
      } else {
        reject(error);
      }
    };
    const gaveUp = () => {
      stop(new Error('nobody waits for the body any more'));
    };
    signal?.addEventListener('abort', gaveUp);
    if (signal?.aborted === true) {
      gaveUp();
    }
    for (const stage of stages) {
      stage.on('error', (error: Error) => {
        stop(error);
      });
    }
    const out = stages[stages.length - 1];
    out?.on('data', (chunk: Buffer) => {
      chunks.push(chunk);
      got += chunk.length;
      if (got >= limit) {
        stop(null);
      }
    });
    out?.on('end', () => {
      stop(null);
    });
  });
}

/**
 * The first `limit` bytes of an entry's data, `length` bytes as they were
 * sent, with `codings` undone, a `deflate` body as zlib's format, else raw;
 * `null` where it does not decode, or the signal came.
 */
export const unpacked = (
  file: string,
  length: number,
  codings: readonly Coding[],
  limit: number,
  signal?: AbortSignal,
): Promise<Buffer | null> =>
  streamed(file, length, codings, limit, signal).catch(async () =>
    codings.includes('deflate') && signal?.aborted !== true
      ? await streamed(
          file,
          length,
          codings.map((coding) => (coding === 'deflate' ? 'deflate-raw' : coding)),
          limit,
          signal,
        ).catch(() => null)
      : null,
  );

/**
 * The file of the entry an answer that just ended has under one of `keys`,
 * which is there a moment after the answer; `null` where there is none of
 * `packed` bytes, which is how long the answer was as it was sent, that is
 * `own`: the entry of another answer of the address may be as long, and
 * `alone` says whether none is. Where more than one is `own`, under the keys
 * of requests with cookies and without, it is not known which.
 */
export async function answerEntry(
  entries: string,
  keys: readonly string[],
  packed: number,
  own: (entry: Entry, alone: boolean) => boolean,
): Promise<string | null> {
  const long: { file: string; entry: Entry }[] = [];
  for (const key of keys) {
    const file = path.join(entries, entryFileName(key));
    const entry = await entryIn(file, key).catch(() => null);
    if (entry?.length === packed) {
      long.push({ file, entry });
    }
  }
  const [mine, ...more] = long.filter(({ entry }) => own(entry, long.length === 1));
  return more.length === 0 ? (mine?.file ?? null) : null;
}

const field = (lines: readonly Line[], name: string) =>
  lines.find((line) => line.name.toLowerCase() === name)?.value ?? null;

/**
 * The body of the page Firefox kept for `url` and shows where it
 * revalidated it (QA round three, browser-05): its driver gives only the
 * wire's `304`, which has none, and refuses a body for any `3xx`. Read
 * from the persona's own HTTP cache (`cache2/entries` of its profile), as
 * Firefox serves it to the tab, never through the page. `head` is the kept
 * head of the page: its `Content-Encoding` is undone (a `deflate` body as
 * zlib's format, else raw), and an entry whose length is not its
 * `Content-Length` is not the whole page and gives nothing. At most `limit`
 * bytes come back: the capture cuts at its bound and says so when it got
 * more. `null` wherever the entry cannot be read as the page.
 */
export async function keptBody(
  entries: string,
  url: string,
  head: readonly Line[],
  limit: number,
): Promise<Buffer | null> {
  const codings = codingsOf(field(head, 'content-encoding'));
  if (codings === null) {
    return null;
  }
  const declared = field(head, 'content-length');
  for (const key of cacheKeys(url)) {
    const file = path.join(entries, entryFileName(key));
    const length = await entryLength(file, key);
    if (length === null) {
      continue;
    }
    if (declared !== null && /^\d+$/.test(declared) && Number(declared) !== length) {
      return null;
    }
    return unpacked(file, length, codings, limit);
  }
  return null;
}
