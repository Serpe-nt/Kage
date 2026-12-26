import { describe, expect, it } from 'vitest';

import { proxyAddresses } from './proxy-address.js';

describe('proxyAddresses', () => {
  it('looks up the host of the proxy and nothing else of it', async () => {
    const asked: string[] = [];
    const found = await proxyAddresses('http://kage:8899', (name) => {
      asked.push(name);
      return Promise.resolve(['172.18.0.4', 'fd00::4']);
    });
    expect(asked).toEqual(['kage']);
    expect(found).toEqual(['172.18.0.4', 'fd00::4']);
  });

  it('asks the system, for which an address is its own', async () => {
    await expect(proxyAddresses('http://127.0.0.1:8899')).resolves.toEqual(['127.0.0.1']);
    const found = await proxyAddresses('http://localhost:8899');
    expect(found.some((address) => address === '127.0.0.1' || address === '::1')).toBe(true);
  });

  it('says nothing of a name that is not found, or not in time', async () => {
    const unknown = () => Promise.reject(new Error('ENOTFOUND'));
    await expect(proxyAddresses('http://kage:8899', unknown)).resolves.toEqual([]);
    const silent = () => new Promise<readonly string[]>(() => undefined);
    await expect(proxyAddresses('http://kage:8899', silent, 5)).resolves.toEqual([]);
  });
});
