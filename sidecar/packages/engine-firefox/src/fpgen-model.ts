import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { pipeline } from 'node:stream/promises';

import { EngineError } from '@kage/engine-core';

/** Where the image and `just setup-camoufox` unpack the second generator's model. */
export const DEFAULT_FPGEN_MODEL_DIR = '/opt/fpgen-model';

/** The release of `scrapfly/fingerprint-generator` the model is taken from (`docs/versions.md`). */
export const FPGEN_MODEL_TAG = 'model-2/2026';

/**
 * SHA-256 of every file of the pinned model, as it lies on disk: the three
 * members of the release archive, and `values.dat`, the unpacked form of
 * the second one, which the generator reads in place.
 */
export const FPGEN_MODEL_FILES: Readonly<Record<string, string>> = {
  'fingerprint-network.json.zst':
    'e1b0a7e60837c347f4b7d5dad4a20c356d521e0593e1bf4a8be39ea1e6a41ac4',
  'values.json.zst': '294decde5b6a1a52ed53d50a894130fa5c58f7cc804b78198f5c33f55b3ba66f',
  'values.dat.zst': '3da2cf0891a4a85ef6458f0fbdf9346acfcd04e5fd279a0ea22d7919e4eaf122',
  'values.dat': '9ce7d16630e91654e73988f7d37e8c99987c09b9c779a7bb9dc7ad6355dcc2f0',
};

/** The file by which `fpgen-js` knows which archive a directory was unpacked from. */
export const FPGEN_MODEL_STAMP = '.pinned-model';

/** SHA-256 of the release archive, which the stamp holds. */
export const FPGEN_MODEL_SHA256 =
  '6530b8322cdaa4ec042921c8d9a0369a0e6e0269ba636c01a7203e4a2f109936';

async function sha256Of(file: string): Promise<string> {
  const hash = createHash('sha256');
  await pipeline(createReadStream(file), hash);
  return hash.digest('hex');
}

/**
 * Checks that a directory holds the pinned model, file by file. The
 * generator itself checks a file's presence and size only; another model
 * would draw other devices from the same recorded seed.
 *
 * @throws {EngineError} `browser_launch_failed`, naming the file that is
 *   missing or changed.
 */
export async function verifyFpgenModel(dir: string): Promise<void> {
  const refuse = (reason: string, cause?: unknown) =>
    new EngineError(
      'browser_launch_failed',
      `the generator \`camoufox\` has no usable model at ${dir}: ${reason}. \`just setup-camoufox\` and the image's build install the pinned one (${FPGEN_MODEL_TAG}); SIDECAR_FPGEN_MODEL_DIR names another place.`,
      { cause },
    );
  const stamp = await readFile(path.join(dir, FPGEN_MODEL_STAMP), 'utf8').catch(
    (error: unknown) => {
      throw refuse(`${FPGEN_MODEL_STAMP} cannot be read`, error);
    },
  );
  if (stamp.trim() !== FPGEN_MODEL_SHA256) {
    throw refuse(`it is of the archive ${stamp.trim().slice(0, 64)}, not ${FPGEN_MODEL_SHA256}`);
  }
  for (const [name, expected] of Object.entries(FPGEN_MODEL_FILES)) {
    const found = await sha256Of(path.join(dir, name)).catch((error: unknown) => {
      throw refuse(`${name} cannot be read`, error);
    });
    if (found !== expected) {
      throw refuse(`${name} is ${found}, not the pinned ${expected}`);
    }
  }
}
