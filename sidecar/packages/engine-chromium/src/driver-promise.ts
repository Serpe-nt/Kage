import { createRequire } from 'node:module';

import type { DriverResponses } from '@kage/engine-core';
import type { Page } from 'patchright';

/** The driver's own side of a page, as far as it is read here. */
interface DriverSide {
  readonly delegate?: { readonly _networkManager?: object };
}

interface NetworkManager {
  setRequestInterception(on: boolean): Promise<void>;
}

/** The driver's side of its pages, as its bundle exports it. */
export interface DriverPages {
  readonly prototype: object;
}

/** The driver's classes that were seen to. */
const seen = new WeakSet<object>();

/**
 * Gives a promise of the driver's that nobody waits for a handler (F280):
 * patchright-core 1.63.0's `CRPage` constructor calls
 * `setRequestInterception(true)` and leaves what comes of it. What the
 * driver sends is the same, and a caller of the driver's that waits for it
 * is still told of a failure.
 *
 * {@link handleDriverPromiseEarly} does it before the first tab; this is
 * done again with every tab the engine makes its own, for a driver where
 * that did not reach the class.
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
  const manager = side.delegate?._networkManager;
  if (manager === undefined || !handled(manager)) {
    throw new Error('the browser driver has no setRequestInterception to wrap');
  }
}

/**
 * Does what {@link handleDriverPromise} does before the browser opens its
 * first tab. The `CRPage` constructor asks the driver's `Page` for its own
 * headers after it made the network manager and before it calls the method:
 * that question, wrapped once, reaches the class in time.
 *
 * @param pages the driver's `Page` class; by default the one of the
 *   patchright-core that `patchright` loads.
 * @throws where the driver has no such class or method.
 */
export function handleDriverPromiseEarly(
  pages: DriverPages | undefined = driverClasses().Page,
): void {
  if (pages === undefined) {
    throw new Error("the browser driver's bundle has no server.Page");
  }
  const kept = pages.prototype as Record<string, unknown>;
  if (seen.has(kept)) {
    return;
  }
  const own = kept['extraHTTPHeaders'];
  if (typeof own !== 'function') {
    throw new Error("the browser driver's page has no extraHTTPHeaders to wrap");
  }
  kept['extraHTTPHeaders'] = function (this: DriverSide, ...given: unknown[]): unknown {
    const manager = this.delegate?._networkManager;
    if (manager !== undefined) {
      // Inside the driver: a class it cannot take is left to the check
      // with the tab.
      handled(manager);
    }
    return (own as (...given: unknown[]) => unknown).apply(this, given);
  };
  seen.add(kept);
}

/** The classes of the driver's own side that are read here, as far as its bundle has them. */
export interface DriverClasses {
  readonly Page?: DriverPages;
  readonly Response?: DriverResponses;
}

/** The classes of the driver's bundle that `patchright` runs. */
export function driverClasses(): DriverClasses {
  const fromPatchright = createRequire(createRequire(import.meta.url).resolve('patchright'));
  const bundle = fromPatchright('patchright-core/lib/coreBundle') as { server?: DriverClasses };
  return bundle.server ?? {};
}

/**
 * Wraps the method on the class of `manager`, once.
 *
 * @returns whether the class has the method.
 */
function handled(manager: object): boolean {
  const kept = Object.getPrototypeOf(manager) as Partial<NetworkManager>;
  if (seen.has(kept)) {
    return true;
  }
  const own = kept.setRequestInterception;
  if (typeof own !== 'function') {
    return false;
  }
  kept.setRequestInterception = function (this: NetworkManager, on: boolean) {
    const done = own.call(this, on);
    done.catch(() => undefined);
    return done;
  };
  seen.add(kept);
  return true;
}
