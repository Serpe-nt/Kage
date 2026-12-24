/**
 * Test support of the Chromium engine. The fixture site launcher,
 * the local authenticated proxy and the end of a suite's folder are shared with the Firefox engine and live in
 * engine-core; they are re-exported here for the tools of this package.
 */
export { removeTempFolder, startFixtureSite, startTestProxy } from '@kage/engine-core/testing';
export type { FixtureRequest, FixtureSite, TestProxy } from '@kage/engine-core/testing';
