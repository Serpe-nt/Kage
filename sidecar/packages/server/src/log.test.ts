import { pino } from 'pino';
import { describe, expect, it } from 'vitest';

import { line, lineShape, originsOnly, shapeFields } from './log.js';

/** A pino logger in Kage's shape whose lines are kept, parsed. */
function logger(): { log: pino.Logger; lines: Record<string, unknown>[] } {
  const lines: Record<string, unknown>[] = [];
  const log = pino(
    { level: 'debug', ...lineShape() },
    {
      write: (text: string) => {
        lines.push(JSON.parse(text) as Record<string, unknown>);
      },
    },
  );
  return { log, lines };
}

describe("the log's shape (F144)", () => {
  it('writes the level in upper case, an ISO time and the text under fields', () => {
    const { log, lines } = logger();
    log.info({ persona: 'p-1', context_id: 'c-1' }, 'closing an idle context');
    log.warn('a text alone');
    expect(lines).toHaveLength(2);
    const [first, second] = lines;
    expect(first).toMatchObject({
      level: 'INFO',
      fields: { message: 'closing an idle context', persona: 'p-1', context_id: 'c-1' },
    });
    expect(String(first?.['timestamp'])).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
    expect(second).toMatchObject({ level: 'WARN', fields: { message: 'a text alone' } });
    for (const written of lines) {
      for (const key of ['msg', 'time', 'pid', 'hostname']) {
        expect(written).not.toHaveProperty(key);
      }
    }
  });

  it('keeps the trace ids at the top and binds a child the same way', () => {
    const { log, lines } = logger();
    log
      .child({ request: 'req-1', trace_id: 'a'.repeat(32) })
      .info({ span_id: 'b'.repeat(16) }, 'x');
    expect(lines[0]).toMatchObject({
      request: 'req-1',
      trace_id: 'a'.repeat(32),
      span_id: 'b'.repeat(16),
      fields: { message: 'x' },
    });
    expect(lines[0]?.['fields']).not.toHaveProperty('span_id');
  });

  it('writes an error by its type and message, a request by method and path, an answer by status', () => {
    const { log, lines } = logger();
    log.error(new TypeError('boom'));
    log.error(new TypeError('boom'), 'it broke');
    log.error({ err: new Error('inner'), code: 'internal' }, 'request failed');
    log.info(
      {
        req: { method: 'GET', url: '/v1/health?x=1', headers: { 'x-kage-sidecar-token': 's' } },
        res: { statusCode: 200, headers: {} },
      },
      'request completed',
    );
    log.info({ count: 1 });
    const fields = lines.map((written) => written['fields'] as Record<string, unknown>);
    expect(fields[0]).toMatchObject({
      message: 'boom',
      error: { type: 'TypeError', message: 'boom' },
    });
    expect(fields[1]).toMatchObject({ message: 'it broke', error: { message: 'boom' } });
    expect(fields[2]).toMatchObject({
      message: 'request failed',
      code: 'internal',
      error: { message: 'inner' },
    });
    expect(fields[3]).toEqual({
      message: 'request completed',
      req: { method: 'GET', url: '/v1/health' },
      res: { status: 200 },
    });
    expect(fields[4]).toEqual({ count: 1 });
    expect(JSON.stringify(lines)).not.toContain('x-kage-sidecar-token');
  });

  it('writes a line by hand in the same shape', () => {
    const written = JSON.parse(line('ERROR', { code: 1, trace_id: 't' }, 'early')) as Record<
      string,
      unknown
    >;
    expect(written).toMatchObject({
      level: 'ERROR',
      trace_id: 't',
      fields: { code: 1, message: 'early' },
    });
    expect(typeof written['timestamp']).toBe('string');
    expect(shapeFields({ gone: undefined, err: 'text' })).toEqual({ fields: { error: 'text' } });
  });
});

describe('addresses in the log', () => {
  it.each([
    ['https://shop.example/a?q=leftout#leftout', 'https://shop.example'],
    ['http://shop.example:8080/leftout', 'http://shop.example:8080'],
    ['HTTPS://Shop.example/leftout', 'https://shop.example'],
    ['https://user:leftout@shop.example/', 'https://shop.example'],
    ['https://[2001:db8::1]:8443/leftout', 'https://[2001:db8::1]:8443'],
    ['https://[::1]', 'https://[::1]'],
    [
      'at [https://shop.example/leftout], (https://[::1])',
      'at [https://shop.example], (https://[::1])',
    ],
    ['wss://live.example/leftout', 'wss://live.example'],
    ['blob:https://shop.example/leftout', 'blob:https://shop.example'],
    // One address inside another is part of it.
    ['https://shop.example/?to=https://other.example/leftout', 'https://shop.example'],
    ["https://shop.example/it's(leftout),leftout;leftout", 'https://shop.example'],
    // A query may hold a backslash, which JSON escapes.
    [String.raw`https://shop.example/?a=\leftout\\leftout`, 'https://shop.example'],
    // A quote ends neither the address nor the line's string.
    ['https://shop.example/a"b?q=leftout', 'https://shop.example'],
    ['https://a%22b.example/leftout', 'https://a"b.example'],
    ['https://a%22,%22b/leftout', 'https://a","b'],
    ['["https://a.example/leftout"]', '["https://a.example"]'],
    // Half a character, which JSON escapes.
    ['https://shop.example/\ud800leftout', 'https://shop.example'],
    ['https://', '(an address)'],
    [
      'the page (https://shop.example/leftout) did not answer',
      'the page (https://shop.example) did not answer',
    ],
    [
      'tabs https://a.example/leftout, https://b.example/leftout.',
      'tabs https://a.example, https://b.example.',
    ],
    ['to "https://shop.example/leftout" now', 'to "https://shop.example" now'],
    ['at https://shop.example/leftout\n    at next', 'at https://shop.example\n    at next'],
    [
      'no address: 10:30, a/b?c=d, file:///app/x.js',
      'no address: 10:30, a/b?c=d, file:///app/x.js',
    ],
  ])('writes %j as %j', (given, written) => {
    const { log, lines } = logger();
    log.warn({ url: given, all: [{ given }] }, given);
    expect(lines).toHaveLength(1);
    expect(lines[0]?.['fields']).toEqual({
      url: written,
      all: [{ given: written }],
      message: written,
    });
    expect(JSON.parse(line('WARN', { url: given }, given))).toMatchObject({
      fields: { url: written, message: written },
    });
  });

  it("cuts them in an error's message, stack and fields, and in what a child is bound to", () => {
    const { log, lines } = logger();
    const address = 'https://shop.example/leftout?q=leftout';
    const error = Object.assign(
      new Error(`could not load ${address}`, { cause: new Error(address) }),
      {
        at: address,
      },
    );
    log.child({ page: address }).error({ err: error }, 'request failed');
    log.error(error);
    expect(lines).toHaveLength(2);
    expect(JSON.stringify(lines)).not.toContain('leftout');
    expect(lines[0]).toMatchObject({
      page: 'https://shop.example',
      fields: { error: { type: 'Error', at: 'https://shop.example' } },
    });
    expect(lines[1]).toMatchObject({
      fields: { message: 'could not load https://shop.example' },
    });
  });

  it('cuts a very long address in one pass', () => {
    const long = `https://shop.example/${').'.repeat(4_000_000)}`;
    expect(originsOnly(`{"url":"${long}"}`)).toBe('{"url":"https://shop.example.)."}');
    const many = 'https://a.example/x '.repeat(100_000);
    expect(originsOnly(many)).toBe('https://a.example '.repeat(100_000));
  });
});
