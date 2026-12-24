import { rm } from 'node:fs/promises';
import { setTimeout as sleep } from 'node:timers/promises';

/** How often a folder is tried, and how long the pause between two tries is. */
const TRIES = 10;
const PAUSE_MS = 200;

/**
 * Removes the temporary folder of a suite, with the profiles of its
 * browsers, as the last step of its `afterAll`, after the browsers and the
 * servers were closed. The folder of one part of the parity suite on
 * Firefox is four to five gigabytes, and nothing else removes it (F478).
 *
 * It never throws. What a suite found out about the engine stands whether
 * or not the folder goes, so one that stays is a line in the output and no
 * failure.
 *
 * @param folder the folder; undefined where the suite failed before it made one.
 */
export async function removeTempFolder(folder: string | undefined): Promise<void> {
  if (folder === undefined) {
    return;
  }
  for (let left = TRIES - 1; ; left--) {
    try {
      // Tried again here and not by `rm` itself, whose `maxRetries` count
      // anew in every directory: minutes, where a folder never goes, and the
      // hook's time runs out before the line below is written.
      await rm(folder, { recursive: true, force: true });
      return;
    } catch (error) {
      if (left === 0) {
        process.stderr.write(`the temporary folder ${folder} stays behind: ${String(error)}\n`);
        return;
      }
      // Something may still have written a file while the folder was emptied.
      await sleep(PAUSE_MS);
    }
  }
}
