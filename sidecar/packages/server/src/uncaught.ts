import { inspect } from 'node:util';

import { line } from './log.js';

const LAST_WORDS = 'an error nobody caught ends the sidecar';

/**
 * How many characters of the message and of the stack are written. A pipe
 * takes 64 KiB at once on Linux, and what is left over is lost as the
 * process ends: half a line is no JSON.
 */
const MAX_MESSAGE = 2000;
const MAX_STACK = 8000;

/**
 * The line that says why the process ends, for an error that may be anything
 * and may throw as it is read.
 */
export function lastLine(thrown: unknown, message: string): string {
  try {
    const text = inspect(thrown, { customInspect: false });
    const error = {
      type: thrown instanceof Error ? thrown.name : typeof thrown,
      message: (thrown instanceof Error ? thrown.message : text).slice(0, MAX_MESSAGE),
      // The stack, the causes and what else the error holds, itself included:
      // no JSON of the error could be written then.
      stack: text.slice(0, MAX_STACK),
    };
    return line('FATAL', { error }, message);
  } catch {
    return line('FATAL', {}, message);
  }
}

/**
 * Writes an error nobody caught, a rejected promise's included, as a line of
 * the log, in the shape of every other, before it ends the process with exit
 * code 1, as Node does by itself.
 *
 * The line goes to standard error, where Node wrote: the logger may not
 * exist yet.
 */
export function logUncaught(): void {
  process.on('uncaughtException', (thrown: unknown) => {
    process.stderr.write(`${lastLine(thrown, LAST_WORDS)}\n`);
    process.exit(1);
  });
}
