import type { Page } from 'patchright';

/** The driver's own side of a page, as far as it is read here. */
interface DriverSide {
  readonly delegate: { readonly _networkManager: object };
}

interface NetworkManager {
  setRequestInterception(on: boolean): Promise<void>;
}

/** The driver's classes that were seen to. */
const seen = new WeakSet<NetworkManager>();

/**
 * Gives a promise of the driver's that nobody waits for a handler (F280):
 * patchright-core 1.63.0's `CRPage` constructor calls
 * `setRequestInterception(true)` and leaves what comes of it. What the
 * driver sends is the same, and a caller of the driver's that waits for it
 * is still told of a failure.
 *
 * It is done with the first tab: the driver exports nothing that leads to
 * the class before there is one.
 *
 * The method is private, and the driver is pinned to one version: a bump of
 * it checks that the method is there and whether this is still needed.
 *
 * @throws where the driver has no such method.
 */
export function handleDriverPromise(page: Page): void {
  const side = (
    page as unknown as { _connection: { toImpl(of: object): DriverSide } }
  )._connection.toImpl(page);
  const kept = Object.getPrototypeOf(side.delegate._networkManager) as NetworkManager;
  if (seen.has(kept)) {
    return;
  }
  // eslint-disable-next-line @typescript-eslint/unbound-method -- called on its own object below
  const own = kept.setRequestInterception as NetworkManager['setRequestInterception'] | undefined;
  if (typeof own !== 'function') {
    throw new Error('the browser driver has no setRequestInterception to wrap');
  }
  kept.setRequestInterception = function (on) {
    const done = own.call(this, on);
    done.catch(() => undefined);
    return done;
  };
  seen.add(kept);
}
