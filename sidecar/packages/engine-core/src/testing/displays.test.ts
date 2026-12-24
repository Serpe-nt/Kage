import { execFile } from 'node:child_process';
import { rmSync, writeFileSync } from 'node:fs';
import { promisify } from 'node:util';

import { describe, expect, it } from 'vitest';

import { DisplayPool, FIRST_DISPLAY } from '../display.js';
import { ownDisplays } from './displays.js';

const run = promisify(execFile);

describe('display numbers of a test (F376)', () => {
  it('are nobody else’s until they are given back, and the only ones its pool hands out', async () => {
    const mine = await ownDisplays(3);
    const others = await ownDisplays(3);
    try {
      expect(new Set([...mine.numbers, ...others.numbers]).size).toBe(6);
      const pool = new DisplayPool(mine.isFree);
      expect([pool.acquire(), pool.acquire(), pool.acquire()]).toEqual(mine.numbers);
      expect(() => pool.acquire()).toThrow('no free X display number');
      // Another process cannot have one either.
      const taken = `require('node:net').createServer()
        .on('error', (error) => { console.log(error.code); })
        .listen({ path: '\\0kage-test-display-${String(mine.numbers[0])}' }, () => { console.log('had it'); process.exit(); });`;
      expect((await run(process.execPath, ['-e', taken])).stdout.trim()).toBe('EADDRINUSE');
      await mine.release();
      // Who has it now is not said: another suite may.
      expect(mine.isFree(mine.numbers[0] ?? 0)).toBe(false);
    } finally {
      await mine.release();
      await others.release();
    }
  });

  it('leave out one with files of a server that was killed', async () => {
    const before = await ownDisplays(1);
    const [number = 0] = before.numbers;
    expect(number).toBeGreaterThanOrEqual(FIRST_DISPLAY);
    // Written while the number is this test's, so that nobody takes it in between.
    const lock = `/tmp/.X${String(number)}-lock`;
    writeFileSync(lock, '    999999\n', { flag: 'wx' });
    try {
      expect(before.isFree(number)).toBe(false);
      await before.release();
      const after = await ownDisplays(1);
      expect(after.numbers).not.toContain(number);
      await after.release();
    } finally {
      rmSync(lock, { force: true });
    }
  });
});
