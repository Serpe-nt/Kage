import type { SavedFile } from './downloads.js';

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
function placeOf(download: ReportedDownload): string | null {
  try {
    const artifact = (download as unknown as { _artifact: Artifact })._artifact;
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

/**
 * A file the browser saves, as {@link Downloads} takes it.
 *
 * @param partial what the browser adds to the name while it writes the
 *   file; nothing where it writes it in its place.
 */
export function savedFile(download: ReportedDownload, partial = ''): SavedFile {
  const place = placeOf(download);
  return {
    url: download.url(),
    name: download.suggestedFilename(),
    places: place === null ? [] : partial === '' ? [place] : [place, `${place}${partial}`],
    ended: download.failure().then(
      (failed) => failed === null,
      () => false,
    ),
    cancel: () => download.cancel(),
  };
}
