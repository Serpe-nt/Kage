// Reads a sidecar's log (spec §20, F144; the shape is `lineShape` of
// sidecar/packages/server/src/log.ts):
//
//   {"level":"INFO","timestamp":"2026-11-05T20:00:00.000Z","fields":{"message":"…",…}}
//
// A log that cannot be read is an error, never an empty answer: when the
// shape changed, the readers here went on and found nothing.

/** The lines of the log in Kage's shape, `{ at, message, url }`; others are passed over. */
function linesOf(text) {
  return text.split('\n').flatMap((line) => {
    let entry;
    try {
      entry = JSON.parse(line);
    } catch {
      return [];
    }
    const at = Date.parse(entry?.timestamp);
    const message = entry?.fields?.message;
    return Number.isNaN(at) || typeof message !== 'string' ? [] : [{ at, message, url: entry.fields.req?.url }];
  });
}

/**
 * When the first context opened and when the self-test asked for its first
 * page after that, in epoch ms: between the two the browser was left alone.
 * `null` where no self-test was asked for. It throws where the log cannot be
 * read: a sidecar logs every request, its health check's to begin with, and
 * a self-test only ever runs in a context that was opened.
 */
export function idleWindow(text) {
  const lines = linesOf(text);
  if (!lines.some((line) => typeof line.url === 'string')) {
    throw new Error("the sidecar's log cannot be read: no line of it is a request in the shape of log.ts");
  }
  const isSelftest = (line) => String(line.url ?? '').endsWith('/selftest');
  const opened = lines.findIndex((line) => line.message === 'context opened');
  if (opened < 0) {
    if (lines.some(isSelftest)) throw new Error("the sidecar's log cannot be read: a self-test ran, and no line says `context opened`");
    return null;
  }
  const asked = lines.slice(opened).find(isSelftest);
  return asked === undefined ? null : { opened: lines[opened].at, asked: asked.at };
}
