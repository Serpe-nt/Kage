/** The driver's own side of a response, as far as it is touched here. */
interface DriverSide {
  _contentPromise?: unknown;
}

/**
 * Has the driver forget the body it read of a response. It keeps every body
 * it handed over for as long as it knows the response, which is for the
 * latest ten thousand; whoever asked has the body, and a later question
 * would be asked of the browser again.
 *
 * The member is private, and the drivers are pinned to one version each
 * (patchright-core 1.63.0, playwright-core 1.62.1): a bump checks that it
 * is there still.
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
