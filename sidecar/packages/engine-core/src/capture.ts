import type { CapturedBody, Header, XhrCapture, XhrKind, XhrResponse } from '@kage/contract';

/** Most bytes the captured bodies of one page have together; the later ones are cut. */
export const MAX_XHR_BODIES = 64_000_000;

/** Default of `XhrCapture.max_responses`. */
export const DEFAULT_MAX_XHR_RESPONSES = 100;

/** The media type of a `Content-Type` value: lower case, without parameters. */
export function mediaType(contentType: string | null | undefined): string | null {
  const type = contentType?.split(';')[0]?.trim().toLowerCase();
  return type === undefined || type === '' ? null : type;
}

/**
 * Whether a response's media type is one a capture filter asks for.
 *
 * A pattern is compared without parameters and without case. Three forms:
 * an exact type (`application/json`), a prefix (`text/*`, and `*\/*` for
 * everything), and a structured-syntax suffix (`+json` matches
 * `application/ld+json`).
 */
export function matchesContentType(
  contentType: string | null | undefined,
  patterns: readonly string[],
): boolean {
  const type = mediaType(contentType);
  if (type === null) {
    return false;
  }
  return patterns.some((raw) => {
    const pattern = raw.trim().toLowerCase();
    if (pattern === '*/*') {
      return true;
    }
    if (pattern.endsWith('/*')) {
      return type.startsWith(pattern.slice(0, -1));
    }
    if (pattern.startsWith('+')) {
      return type.endsWith(pattern);
    }
    return type === pattern;
  });
}

/**
 * UTF-8 as text, `null` for other bytes. Of a body that was `cut` the last
 * character may be there in part and is left out then. A byte order mark is
 * part of the body: it is kept (F566), which is what `ignoreBOM` says.
 */
function decodeUtf8(bytes: Uint8Array, cut: boolean): string | null {
  try {
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes, {
      stream: cut,
    });
  } catch {
    return null;
  }
}

/**
 * Turns a response body into its contract form: at most `maxBytes` of it,
 * as text when it is valid UTF-8 and as base64 otherwise.
 *
 * A cut can fall inside a multi-byte character, whose bytes are then dropped
 * so that a text body stays text. Where nothing says that the body is UTF-8
 * (all before them is ASCII, and what follows them in `body` does not end
 * the character), they may be a whole character of another encoding and are
 * kept, in base64 (F614).
 *
 * @param size how many bytes the body had, where `body` is only its beginning.
 */
export function captureBody(
  body: Uint8Array,
  maxBytes: number,
  size = body.byteLength,
): CapturedBody {
  const kept = body.subarray(0, maxBytes);
  const truncated = size > kept.byteLength;
  const text = decodeUtf8(kept, truncated);
  if (text !== null) {
    const read = Buffer.byteLength(text);
    const first = kept[read] ?? 0;
    const character = body.subarray(read, read + (first < 0xe0 ? 2 : first < 0xf0 ? 3 : 4));
    if (read === kept.byteLength || read !== text.length || decodeUtf8(character, false) !== null) {
      return { bytes: size, truncated, encoding: 'utf8', data: text };
    }
  }
  return {
    bytes: size,
    truncated,
    encoding: 'base64',
    data: Buffer.from(kept).toString('base64'),
  };
}

/** The first bytes of a body, as bytes of their own where the body is longer. */
export function bodyStart(body: Uint8Array, bytes: number): Uint8Array {
  return body.byteLength <= bytes ? body : Uint8Array.from(body.subarray(0, bytes));
}

/** Cuts bodies to `limit` bytes together, in their order: the first ones stay whole. Gives what they have then. */
export function cutBodies(records: Iterable<{ body: Uint8Array | null }>, limit: number): number {
  let left = limit;
  for (const record of records) {
    if (record.body !== null) {
      record.body = bodyStart(record.body, left);
      left -= record.body.byteLength;
    }
  }
  return limit - left;
}

/**
 * A text cut to at most `maxBytes` of UTF-8, never inside a character. Half
 * a character pair is U+FFFD, as UTF-8 writes it, whether the text is cut or
 * not: Kage reads no JSON that holds one.
 */
export function truncateText(text: string, maxBytes: number): { text: string; truncated: boolean } {
  const bytes = Buffer.from(text, 'utf8');
  if (bytes.byteLength <= maxBytes) {
    return { text: text.toWellFormed(), truncated: false };
  }
  let end = maxBytes;
  // Step back over continuation bytes (10xxxxxx) to a character boundary.
  while (end > 0 && ((bytes[end] ?? 0) & 0xc0) === 0x80) {
    end -= 1;
  }
  return { text: bytes.subarray(0, end).toString('utf8'), truncated: true };
}

/** Response headers in contract form: order kept, names in lower case. */
export function toHeaders(headers: readonly { name: string; value: string }[]): Header[] {
  return headers.map(({ name, value }) => ({ name: name.toLowerCase(), value }));
}

/** The first value of a header, compared without case. */
export function headerValue(headers: readonly Header[], name: string): string | null {
  const wanted = name.toLowerCase();
  return headers.find((header) => header.name.toLowerCase() === wanted)?.value ?? null;
}

/** The host of a URL, lower case; `null` for anything without one. */
export function hostOf(url: string): string | null {
  try {
    const { hostname } = new URL(url);
    return hostname === '' ? null : hostname.toLowerCase();
  } catch {
    return null;
  }
}

/** The origin of an `http` or `https` URL; `null` for anything else. */
export function httpOrigin(url: string): string | null {
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.origin : null;
  } catch {
    return null;
  }
}

/** One XHR or fetch() response as an engine saw it. */
export interface ObservedXhr {
  readonly url: string;
  readonly method: string;
  readonly kind: XhrKind;
  readonly status: number;
  readonly contentType: string | null;
  /** The body or its beginning; `null` when the browser no longer held it. */
  readonly body: Uint8Array | null;
  /** How many bytes the body had. */
  readonly size: number;
  /** Whether the page had more responses before it than any filter keeps: it is only counted. */
  readonly beyond?: boolean;
}

/**
 * Applies a capture filter to the XHR and fetch() responses of one page:
 * which ones are kept, how much of each body, and how many were dropped
 * because the page had more than the filter allows.
 */
export class XhrCollector {
  private readonly kept: XhrResponse[] = [];
  private droppedCount = 0;
  private readonly limit: number;

  /** @param filter the request's filter; `null` keeps nothing. */
  constructor(private readonly filter: XhrCapture | null) {
    this.limit = filter?.max_responses ?? DEFAULT_MAX_XHR_RESPONSES;
  }

  /**
   * Whether a response with this media type is wanted and there is still
   * room for it. An engine asks before it reads a body, so a body nobody
   * wants is never fetched. A wanted response without room counts as dropped.
   */
  wants(contentType: string | null | undefined): boolean {
    if (this.filter === null || !matchesContentType(contentType, this.filter.content_types)) {
      return false;
    }
    if (this.kept.length >= this.limit) {
      this.droppedCount += 1;
      return false;
    }
    return true;
  }

  /** Keeps a response that {@link wants} accepted. */
  add(observed: ObservedXhr): void {
    if (this.filter === null || this.kept.length >= this.limit || observed.beyond === true) {
      this.droppedCount += 1;
      return;
    }
    const body =
      observed.body === null
        ? null
        : captureBody(observed.body, this.filter.max_bytes, observed.size);
    this.kept.push({
      url: observed.url,
      method: observed.method,
      kind: observed.kind,
      status: observed.status,
      content_type: mediaType(observed.contentType),
      // Given as text beside the result, where a mark in front of it would
      // keep a caller from reading its JSON.
      body: body?.encoding === 'utf8' ? { ...body, data: body.data.replace(/^\uFEFF/, '') } : body,
    });
  }

  /** The kept responses, in the order they were added. */
  responses(): XhrResponse[] {
    return [...this.kept];
  }

  /** Matching responses that were not kept. */
  get dropped(): number {
    return this.droppedCount;
  }
}
