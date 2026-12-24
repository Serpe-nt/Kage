import { describe, expect, it } from 'vitest';

import { buildOpenApiDocument, runCli, serializeOpenApi, type CliIo } from './index.js';

interface FakeIo extends CliIo {
  readonly files: Map<string, string>;
  readonly stdout: string[];
  readonly stderr: string[];
}

function fakeIo(files: Record<string, string> = {}): FakeIo {
  const io: FakeIo = {
    files: new Map(Object.entries(files)),
    stdout: [],
    stderr: [],
    read: (path) => io.files.get(path) ?? null,
    write: (path, text) => {
      io.files.set(path, text);
    },
    out: (line) => {
      io.stdout.push(line);
    },
    err: (line) => {
      io.stderr.push(line);
    },
  };
  return io;
}

const current = serializeOpenApi(buildOpenApiDocument());

describe('contract command line', () => {
  it('emits the document', () => {
    const io = fakeIo();
    expect(runCli(['emit', 'openapi.json'], io)).toBe(0);
    expect(io.files.get('openapi.json')).toBe(current);
    expect(io.stdout).toEqual(['wrote openapi.json']);
  });

  it('checks a committed document', () => {
    expect(runCli(['check', 'openapi.json'], fakeIo({ 'openapi.json': current }))).toBe(0);

    const stale = fakeIo({
      'openapi.json': current.replace('Kage browser sidecar', 'Something else'),
    });
    expect(runCli(['check', 'openapi.json'], stale)).toBe(1);
    expect(stale.stderr.join('\n')).toContain('just openapi');

    const missing = fakeIo();
    expect(runCli(['check', 'openapi.json'], missing)).toBe(1);
  });

  it.each([[[]], [['emit']], [['check']], [['frobnicate', 'openapi.json']]])(
    'prints the usage for %j',
    (argv) => {
      const io = fakeIo();
      expect(runCli(argv, io)).toBe(2);
      expect(io.stderr.join('\n')).toContain('usage: contract');
    },
  );
});
