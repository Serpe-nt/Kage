import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const { stop, startAudioServer, loadEngine, logUncaught } = vi.hoisted(() => {
  const stop = vi.fn(() => Promise.resolve());
  return {
    stop,
    startAudioServer: vi.fn(() => Promise.resolve({ address: 'unix:/nowhere', stop })),
    loadEngine: vi.fn(() =>
      Promise.reject(new Error('no usable model at https://shop.example/page?q=leftout')),
    ),
    logUncaught: vi.fn(),
  };
});
vi.mock('@kage/engine-core', async (original) => ({
  ...(await original<object>()),
  startAudioServer,
}));
vi.mock('./engine-loader.js', () => ({ loadEngine }));
vi.mock('./uncaught.js', async (original) => ({
  ...(await original<object>()),
  logUncaught,
}));
vi.mock('./watchdog.js', () => ({ startWatchdog: vi.fn() }));

describe('a sidecar whose engine does not start', () => {
  beforeEach(() => {
    vi.stubEnv('ENGINE', 'firefox');
    vi.stubEnv('SIDECAR_TOKEN', 'a-token-of-the-tests-that-is-long-enough');
    vi.stubEnv('SIDECAR_AUDIO', 'pulse');
  });
  afterEach(() => {
    vi.unstubAllEnvs();
    vi.restoreAllMocks();
    process.exitCode = undefined;
  });

  it('says why in a line of the log, and stops the sound server that would keep the process alive', async () => {
    const said = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    await import('./main.js');
    expect(logUncaught).toHaveBeenCalledOnce();
    expect(startAudioServer).toHaveBeenCalledOnce();
    const lines = said.mock.calls
      .map(([text]) => String(text))
      .filter((text) => text.includes('failed to start'));
    expect(lines).toHaveLength(1);
    const written = lines[0] ?? '';
    expect(written).toMatch(/^[^\n]+\n$/);
    expect(written).not.toContain('leftout');
    expect(JSON.parse(written)).toMatchObject({
      level: 'FATAL',
      fields: {
        message: 'the sidecar failed to start',
        error: { type: 'Error', message: 'no usable model at https://shop.example' },
      },
    });
    expect(process.exitCode).toBe(1);
    expect(stop).toHaveBeenCalledOnce();
  });
});
