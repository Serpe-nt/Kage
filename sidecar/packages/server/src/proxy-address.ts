import { lookup } from 'node:dns/promises';

/** How long the lookup of a proxy's name may hold up the open that asks for it. */
const LOOKUP_BOUND_MS = 2000;

/** Every address of a name, as the system finds them; an address is its own. */
const find = async (name: string): Promise<readonly string[]> =>
  (await lookup(name, { all: true })).map(({ address }) => address);

/**
 * The addresses a proxy's host has now (F560). Empty where nothing can be
 * said of them: a name that is not found, or not in time.
 *
 * @param server the proxy as a context is opened with it, `http://host:port`.
 */
export async function proxyAddresses(
  server: string,
  resolve: (name: string) => Promise<readonly string[]> = find,
  boundMs = LOOKUP_BOUND_MS,
): Promise<readonly string[]> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<readonly string[]>((settle) => {
    timer = setTimeout(() => {
      settle([]);
    }, boundMs);
  });
  const found = resolve(new URL(server).hostname).catch((): readonly string[] => []);
  return Promise.race([found, late]).finally(() => {
    clearTimeout(timer);
  });
}
