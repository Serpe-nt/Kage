import path from 'node:path';

import { PARTIAL, type SavedFile } from './downloads.js';

/** A file the browser saves, as either driver reports it (`download` of a context). */
export interface ReportedDownload {
  url(): string;
  suggestedFilename(): string;
  /** Settles once the browser is done with it: why it broke off, or null. */
  failure(): Promise<string | null>;
  cancel(): Promise<void>;
}

/**
 * Where the driver has the browser save a file: a directory of the driver's
 * own, under a name the driver drew. Its public face says so only once the
 * file is whole (`path()`), and a file is to be cut while it comes, so this
 * reads the driver's own side of it, in the process the driver runs in. The
 * drivers are pinned to one version each, and the tests in real browsers
 * fail where another keeps it elsewhere. `null` where it cannot be read.
 */
function placeOf(download: object): string | null {
  try {
    const artifact = (download as { _artifact: Artifact })._artifact;
    const kept = artifact._connection.toImpl(artifact) as { localPath(): unknown };
    const place = kept.localPath();
    return typeof place === 'string' && place !== '' ? place : null;
  } catch {
    return null;
  }
}

interface Artifact {
  readonly _connection: { toImpl(of: object): unknown };
}

/** What the driver calls a file, which is its name in the directory; `null` where it cannot be read. */
export function downloadId(download: object): string | null {
  const place = placeOf(download);
  return place === null ? null : path.basename(place);
}

/**
 * Has the browser give up a file by the driver's id, as the driver's own
 * `cancel` does: for one it reported no download of.
 */
export async function cancelById(context: object, id: string): Promise<void> {
  const own = (context as Artifact)._connection.toImpl(context) as {
    cancelDownload(id: string): Promise<void>;
  };
  await own.cancelDownload(id);
}

/** A file the browser saves, as {@link Downloads} takes it. */
export function savedFile(download: ReportedDownload): SavedFile {
  const place = placeOf(download);
  return {
    id: place === null ? '' : path.basename(place),
    url: download.url(),
    name: download.suggestedFilename(),
    places: place === null ? [] : [place, `${place}${PARTIAL}`],
    ended: download.failure().then(
      (failed) => failed === null,
      () => false,
    ),
    cancel: () => download.cancel(),
  };
}
