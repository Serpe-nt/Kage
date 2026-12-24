/**
 * What the captures of this folder share: a certificate for the hosts of a
 * site on loopback, and the pinned Camoufox as a persona that trusts it and
 * reaches nothing but that site.
 */
import { execFile } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import { promisify } from 'node:util';

import { ArtifactWriter, silentLog, type FingerprintDocument } from '@kage/engine-core';
import type { TestProxy } from '@kage/engine-core/testing';

import { createEngine, profilePaths } from '../index.js';

const run = promisify(execFile);

/** A throwaway authority in `dir` and a certificate of it for `hosts`. */
export async function certificate(
  dir: string,
  hosts: readonly string[],
): Promise<{ key: string; cert: string; ca: string }> {
  const at = (name: string) => path.join(dir, name);
  const ec = ['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes'];
  await run('openssl', [
    ...['req', '-x509', ...ec, '-days', '2', '-subj', '/CN=kage capture authority'],
    ...['-keyout', at('ca.key'), '-out', at('ca.pem')],
  ]);
  await run('openssl', [
    ...['req', ...ec, '-subj', `/CN=${hosts[0] ?? 'kage.test'}`],
    ...['-keyout', at('key.pem'), '-out', at('server.csr')],
  ]);
  writeFileSync(
    at('ext.cnf'),
    `subjectAltName=${hosts.map((host) => `DNS:${host}`).join(',')}\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n`,
  );
  await run('openssl', [
    ...['x509', '-req', '-in', at('server.csr'), '-CA', at('ca.pem'), '-CAkey', at('ca.key')],
    ...['-CAcreateserial', '-days', '2', '-extfile', at('ext.cnf'), '-out', at('cert.pem')],
  ]);
  return {
    key: readFileSync(at('key.pem'), 'utf8'),
    cert: readFileSync(at('cert.pem'), 'utf8'),
    ca: at('ca.pem'),
  };
}

/** Opens an address in the browser and returns once it has loaded. */
export type Open = (url: string) => Promise<void>;

/** The pinned browser as one persona, on a profile of its own in `root`. */
export interface CaptureBrowser {
  /** Runs `visits` in the browser and closes it; the profile stays. */
  session(visits: (open: Open) => Promise<void>): Promise<void>;
  /** The browser's version, once a session was open. */
  version(): string;
  close(): Promise<void>;
}

/** A persona on Windows whose browser trusts the authority `ca` and leaves
 * through `proxy`. */
export async function captureBrowser(
  root: string,
  ca: string,
  proxy: TestProxy,
): Promise<CaptureBrowser> {
  const engine = await createEngine({
    personasDir: path.join(root, 'personas'),
    allowCrossOsClaims: false,
    gl: 'llvmpipe',
    selftestPages: [],
    log: silentLog,
  });
  const database = profilePaths(path.join(root, 'personas', 'capture')).userData;
  await mkdir(database, { recursive: true, mode: 0o700 });
  await run('certutil', ['-d', `sql:${database}`, '-N', '--empty-password']);
  await run('certutil', [
    ...['-d', `sql:${database}`, '-A', '-t', 'C,,', '-n', 'kage-capture', '-i', ca],
  ]);
  const { fingerprint } = await engine.generatePersona({
    seed: 'ca97c2e04f1b3d5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2',
    claimed_os: 'windows',
    languages: ['en-US', 'en'],
    generator: 'camoufox-js',
    screen: { min_width: 1600, max_width: 1920, min_height: 900, max_height: 1080 },
  });
  const document = fingerprint as FingerprintDocument;
  const env = {
    artifacts: new ArtifactWriter(path.join(root, 'artifacts')),
    defaultArtifactPrefix: 'capture',
  };
  let version = '';
  return {
    async session(visits) {
      const context = await engine.openContext({
        persona_id: '0199c1f2-6b7a-7c3e-9d41-00000000cafe',
        fingerprint: document,
        proxy: { server: proxy.server, username: proxy.username, password: proxy.password },
        locale: 'en-US',
        languages: ['en-US', 'en'],
        timezone: 'UTC',
        geolocation: null,
        screen: document.native.screen,
        profile_dir: 'capture',
      });
      version = context.browserVersion;
      try {
        await visits(async (url) => {
          const result = await context.navigate(
            {
              url,
              wait: { until: 'load' },
              capture: {
                ...{ dom: false, raw: false, xhr: null, console: false },
                ...{ screenshot: null, pdf: null },
              },
              timeout_ms: 30_000,
            },
            env,
          );
          if (result.error !== null) {
            throw new Error(`${url}: ${result.error.message}`);
          }
        });
      } finally {
        await context.close();
      }
    },
    version: () => version,
    close: () => engine.close(),
  };
}
