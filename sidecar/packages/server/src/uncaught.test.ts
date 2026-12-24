import { spawnSync } from 'node:child_process';

import { describe, expect, it } from 'vitest';

/** Runs a script in a node process of its own that has the handler. */
function run(script: string) {
  const program = `
    import { registerHooks } from 'node:module';
    // The sources name each other as the built files do.
    registerHooks({
      resolve: (specifier, context, next) =>
        next(specifier.startsWith('./') ? specifier.replace(/\\.js$/, '.ts') : specifier, context),
    });
    const { logUncaught } = await import(${JSON.stringify(new URL('./uncaught.ts', import.meta.url).href)});
    logUncaught();
    // Nothing after the error runs.
    setTimeout(() => process.exit(3), 5000);
    ${script}`;
  const child = spawnSync(process.execPath, ['--input-type=module', '-e', program], {
    encoding: 'utf8',
    timeout: 20_000,
  });
  return { code: child.status, stdout: child.stdout, stderr: child.stderr };
}

const ADDRESS = 'https://shop.example/page?q=leftout';

describe('an error nobody caught', () => {
  it.each([
    ['an error', `throw new TypeError('no answer from ${ADDRESS}');`, 'TypeError'],
    [
      'an error in a callback, with a cause',
      `setImmediate(() => { throw new Error('failed', { cause: new Error('at ${ADDRESS}') }); });`,
      'Error',
    ],
    ['a rejected promise', `void Promise.reject(new Error('gone: ${ADDRESS}'));`, 'Error'],
    [
      'an error that holds itself',
      `const error = new Error('x'); error.self = error; error.url = '${ADDRESS}'; throw error;`,
      'Error',
    ],
    ['a text', `throw '${ADDRESS}';`, 'string'],
    [
      // More than a pipe takes at once: the rest would be lost.
      'an error longer than a line may be',
      `throw new RangeError('${ADDRESS} ' + 'x'.repeat(1_000_000));`,
      'RangeError',
    ],
  ])(
    'is one line of the log, and the process ends as before: %s',
    (_what, script, type) => {
      const { code, stdout, stderr } = run(script);
      expect(stderr).not.toContain('leftout');
      expect(stderr).not.toContain('/page');
      expect({ code, stdout }).toEqual({ code: 1, stdout: '' });
      expect(stderr.length).toBeLessThan(32_768);
      const lines = stderr.trimEnd().split('\n');
      expect(lines).toHaveLength(1);
      const written = JSON.parse(lines[0] ?? '') as {
        level: string;
        fields: { message: string; error: { type: string; stack: string } };
      };
      expect(written.level).toBe('FATAL');
      expect(written.fields.message).toBe('an error nobody caught ends the sidecar');
      expect(written.fields.error.type).toBe(type);
      // Where it was thrown, and what it was about, as far as the origin.
      expect(written.fields.error.stack).toContain('https://shop.example');
    },
    30_000,
  );

  it('is a line without the error where that one cannot be read', () => {
    const { code, stderr } = run(
      `const error = new Error('x');
       Object.defineProperty(error, 'message', { get() { throw new Error('${ADDRESS}'); } });
       throw error;`,
    );
    expect(code).toBe(1);
    expect((JSON.parse(stderr) as { fields: object }).fields).toEqual({
      message: 'an error nobody caught ends the sidecar',
    });
  }, 30_000);
});
