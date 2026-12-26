/** The wrapper Chrome is started through gives it the locale it is told to use (F546). */
import { execFile } from 'node:child_process';
import { chmod, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';

import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { CHROME_WRAPPER } from './engine.js';

describe('the locale of the browser process (F546)', () => {
  let home = '';

  beforeEach(async () => {
    home = await mkdtemp(path.join(tmpdir(), 'kage-locale-'));
    // Says what it was told and which characters the C library reads by it;
    // `locale` complains where one of the names it was given is not there.
    const chrome = path.join(home, 'chrome');
    await writeFile(
      chrome,
      '#!/bin/sh\necho "$LANG $FC_LANG $LC_CTYPE"\nlocale charmap\nexec locale >/dev/null\n',
    );
    await chmod(chrome, 0o755);
  });
  afterEach(() => rm(home, { recursive: true, force: true }));

  const start = async (LANG: string) => {
    const { stdout, stderr } = await promisify(execFile)(CHROME_WRAPPER, [], {
      env: { PATH: process.env['PATH'], HOME: home, KAGE_CHROME: path.join(home, 'chrome'), LANG },
    });
    return [...stdout.trim().split('\n'), stderr];
  };

  // No system has a locale for the second and the third.
  it.each(['de_DE.UTF-8', 'en_DE.UTF-8', 'zh_Hant-TW.UTF-8'])(
    'is the persona’s, in UTF-8, at every start: %s',
    async (lang) => {
      const told = [`${lang} ${lang} C.UTF-8`, 'UTF-8', ''];
      expect(await start(lang)).toEqual(told);
      expect(await start(lang)).toEqual(told);
    },
  );
});
