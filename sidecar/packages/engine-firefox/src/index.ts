import { dropLeftDownloadDirs, type Engine, type EngineOptions } from '@kage/engine-core';

import { FirefoxEngine } from './engine.js';
import { DEFAULT_FPGEN_MODEL_DIR } from './fpgen-model.js';
import { DEFAULT_CAMOUFOX_DIR, detectHost } from './host.js';
import { dropLeftPrintDirs } from './print-dir.js';

export {
  CAMOUFOX_WRAPPER,
  FirefoxEngine,
  matchProfileToBuild,
  profilePaths,
  type ProfilePaths,
} from './engine.js';
export { FirefoxContext, classifyNavigationError, joinedHeaders } from './context.js';
export * from './fingerprint.js';
export * from './fontconfig.js';
export * from './fpgen-model.js';
export * from './host.js';
export * from './launch-plan.js';
export * from './official-checks.js';
export * from './official-generator.js';
export * from './omni.js';
export * from './upgrade.js';

/**
 * Creates the Firefox engine: Camoufox on one virtual display per persona.
 *
 * `SIDECAR_CAMOUFOX_DIR` names another directory than the image's for the
 * unpacked build. The build must be the pinned one, with the archive of its
 * own scripts as it was released (`CAMOUFOX_OMNI_SHA256`).
 *
 * With the second generator set (`personaGenerator`, ADR 0019) its model
 * must be there and be the pinned one too; `SIDECAR_FPGEN_MODEL_DIR` names
 * another directory than the image's. Without it nothing looks for a model.
 *
 * @throws {EngineError} `browser_launch_failed` when there is no such build,
 *   or no such model for the generator that is set.
 */
export async function createEngine(options: EngineOptions): Promise<Engine> {
  const host = await detectHost(process.env['SIDECAR_CAMOUFOX_DIR'] ?? DEFAULT_CAMOUFOX_DIR);
  const engine = new FirefoxEngine(
    options,
    host,
    process.env['SIDECAR_FPGEN_MODEL_DIR'] ?? DEFAULT_FPGEN_MODEL_DIR,
  );
  const generator = options.personaGenerator ?? 'camoufox-js';
  if (generator === 'camoufox') {
    await engine.officialGenerator();
  }
  await dropLeftPrintDirs(options.log);
  await dropLeftDownloadDirs(options.log);
  options.log.info(
    { camoufox: `${host.version}-${host.release}`, cpus: host.cpus.length, generator },
    'firefox engine ready',
  );
  return engine;
}
