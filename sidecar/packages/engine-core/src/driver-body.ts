/** The driver's own side of a response, as far as it is touched here. */
interface DriverSide {
  _contentPromise?: unknown;
}

/** The class of the driver's own side of its responses, as its bundle exports it. */
export interface DriverResponses {
  readonly prototype: object;
}

/**
 * Checks, before a browser is started, that {@link letGoOfBody} has the
 * driver forget a body (ADR 0016). No response exists by then, so the
 * driver's own method that reads a body is asked for that of a stand-in: it
 * has to keep what it gives in the member, and to read anew once that is
 * empty.
 *
 * What is read here is private, and the drivers are pinned to one version
 * each (patchright-core 1.63.0, playwright-core 1.62.1): a bump checks that
 * it is there still.
 *
 * @throws where the driver does not, so that no browser runs with a driver
 *   that keeps every body.
 */
export function checkBodies(responses: DriverResponses | undefined): void {
  let lets = false;
  try {
    const standIn = Object.create(responses?.prototype ?? null) as DriverSide & {
      _finishedPromise: Promise<void>;
      internalBody(): unknown;
    };
    // A response that never ends: nothing is read of it.
    standIn._finishedPromise = new Promise(() => undefined);
    const body = standIn.internalBody();
    const keeps = standIn._contentPromise === body && standIn.internalBody() === body;
    standIn._contentPromise = null;
    lets = keeps && standIn.internalBody() !== body;
  } catch {
    // Something it needs is not there.
  }
  if (!lets) {
    throw new Error(
      'the driver is not the one Kage knows: it would keep the body of every response',
    );
  }
}

/**
 * Has the driver forget the body it read of a response. It keeps every body
 * it handed over for as long as it knows the response, which is for the
 * latest ten thousand; whoever asked has the body, and a later question
 * would be asked of the browser again.
 *
 * It never throws: a page's end calls it. That the driver has what it needs
 * is checked before the browser starts ({@link checkBodies}).
 */
export function letGoOfBody(response: object): void {
  try {
    const { _connection: connection } = response as {
      _connection?: { toImpl(of: object): DriverSide | undefined };
    };
    const side = connection?.toImpl(response);
    if (side !== undefined && '_contentPromise' in side) {
      side._contentPromise = null;
    }
  } catch {
    // The driver no longer knows the response, nor its body.
  }
}
