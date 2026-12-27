import { mkdtemp, readFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

import type { ExpectedIdentity, Finding, SelftestPage } from '@kage/contract';
import { describe, expect, it } from 'vitest';

import {
  ArtifactWriter,
  DEFAULT_SETTLE_MS,
  FindingList,
  NavigationFailed,
  PROBE_REPORT_SELECTOR,
  SELFTEST_RETRY_PAUSE_MS,
  judgeCreepjs,
  judgeEcho,
  judgeGeneric,
  judgeProbe,
  judgeSannysoft,
  judgedAnything,
  parseProbeReport,
  runSelftest,
  scoreFindings,
  verdict,
  type LoadedPage,
  type ProbeReport,
  type ProbeScope,
  type SelftestDriver,
} from '../index.js';

const LINUX_UA =
  'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36';
const WINDOWS_UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36';

const expected: ExpectedIdentity = {
  claimed_os: 'linux',
  browser_major: 155,
  timezone: 'Europe/Berlin',
  languages: ['de-DE', 'de', 'en-US', 'en'],
};

const HIGH_ENTROPY = {
  platform: 'Linux',
  platform_version: '',
  architecture: 'x86',
  bitness: '64',
  ua_full_version: '155.0.8059.39',
};

const scope = (change: Partial<ProbeScope> = {}): ProbeScope => ({
  user_agent: LINUX_UA,
  platform: 'Linux x86_64',
  // Chrome has no oscpu; what these tests do not judge is null.
  oscpu: null,
  app_version: null,
  language: null,
  intl_locale: null,
  fonts: null,
  screen: null,
  languages: ['de-DE', 'de', 'en-US', 'en'],
  hardware_concurrency: 8,
  device_memory: 16,
  timezone: 'Europe/Berlin',
  uad_platform: 'Linux',
  high_entropy: HIGH_ENTROPY,
  // Chrome has neither privacy signal in a script.
  gpc: null,
  dnt: null,
  webgl: {
    vendor: 'Google Inc. (Mesa)',
    renderer: 'ANGLE (Mesa, llvmpipe (LLVM 20.1.2 256 bits), OpenGL 4.5)',
    plain_renderer: null,
    version: null,
    shading_language: null,
    max_texture_size: null,
    extensions: null,
  },
  error: null,
  ...change,
});

const navigationHeaders: [string, string][] = [
  ['Host', 'fixture.localhost'],
  ['sec-ch-ua-platform', '"Linux"'],
  ['User-Agent', LINUX_UA],
  ['Accept', 'text/html'],
];

const report = (change: (report: ProbeReport) => void = () => undefined): ProbeReport => {
  const value: ProbeReport = {
    kage_probe: 1,
    missing: [],
    environment: null,
    // A page nobody touched: loaded by a typed navigation, no input, no activation.
    activation: {
      samples: [
        { at: 'start', ms: 12, is_active: false, has_been_active: false, audio_state: 'suspended' },
        {
          at: 'load+500ms',
          ms: 640,
          is_active: false,
          has_been_active: false,
          audio_state: 'suspended',
        },
      ],
      reached_from_own_origin: false,
      trusted_input_events: 0,
      activating_input_events: 0,
      input_types: [],
      autoplay_policy: null,
    },
    scopes: {
      window: scope(),
      iframe_same_origin: scope(),
      iframe_srcdoc: scope(),
      iframe_blank: scope(),
      worker: scope(),
      blob_worker: scope(),
    },
    automation: {
      webdriver: false,
      console_stack_reads: 0,
      getters_native: true,
      illegal_invocation_throws: true,
      navigator_own_properties: [],
      driver_worker: 'throws',
      set_globals: [],
    },
    requests: {
      navigation: navigationHeaders,
      iframe: navigationHeaders,
      fetch: navigationHeaders,
      worker_script: [['User-Agent', LINUX_UA]],
      worker_fetch: [['User-Agent', LINUX_UA]],
    },
  };
  change(value);
  return value;
};

const failed = (findings: readonly Finding[]) =>
  findings.filter((finding) => finding.status === 'fail').map((finding) => finding.check);
const hardFailed = (findings: readonly Finding[]) =>
  findings
    .filter((finding) => finding.status === 'fail' && finding.hard)
    .map((finding) => finding.check);

describe('score and verdict', () => {
  const finding = (status: Finding['status'], weight = 1, hard = false): Finding => ({
    page: 'p',
    check: 'c',
    status,
    hard,
    weight,
    observed: null,
    expected: null,
  });

  it('scores fails fully, warns by half and unknowns not at all', () => {
    expect(scoreFindings([])).toBe(100);
    expect(scoreFindings([finding('unknown'), finding('unknown')])).toBe(100);
    expect(scoreFindings([finding('pass'), finding('pass')])).toBe(100);
    expect(scoreFindings([finding('pass'), finding('fail')])).toBe(50);
    expect(scoreFindings([finding('pass'), finding('warn')])).toBe(75);
    expect(scoreFindings([finding('pass'), finding('fail'), finding('unknown')])).toBe(50);
    expect(scoreFindings([finding('fail', 1), finding('pass', 2)])).toBe(66.7);
    expect(scoreFindings([finding('fail', 0), finding('pass', 1)])).toBe(100);
  });

  it('passes without a hard failure at or above the threshold', () => {
    expect(verdict([finding('pass')], 90, true)).toEqual({
      score: 100,
      passed: true,
      complete: true,
    });
    const nine = Array.from({ length: 9 }, () => finding('pass'));
    expect(verdict([...nine, finding('fail')], 90, true)).toMatchObject({
      score: 90,
      passed: true,
    });
    expect(verdict([...nine.slice(1), finding('fail')], 90, true)).toMatchObject({
      score: 88.9,
      passed: false,
    });
  });

  it('fails on one hard failure whatever the score', () => {
    const many = Array.from({ length: 99 }, () => finding('pass'));
    expect(verdict([...many, finding('fail', 1, true)], 90, true)).toMatchObject({
      score: 99,
      passed: false,
    });
    // A hard check that only warns does not fail the run.
    expect(verdict([...many, finding('warn', 1, true)], 90, true).passed).toBe(true);
  });

  it('is incomplete when a page was not read or a finding is unknown, and still passes', () => {
    expect(verdict([finding('pass'), finding('unknown')], 90, true)).toEqual({
      score: 100,
      passed: true,
      complete: false,
    });
    expect(verdict([finding('pass')], 90, false).complete).toBe(false);
  });

  // F77: the report of a page that could not be read said `passed: true`.
  it('passes nothing when no check was judged, and is not complete either', () => {
    const nothing = { score: 100, passed: false, complete: false };
    expect(verdict([finding('unknown'), finding('unknown', 1, true)], 90, false)).toEqual(nothing);
    // Every page arrived, and none had a check to judge (a `generic` page without rules).
    expect(verdict([], 90, true)).toEqual(nothing);
    expect(verdict([], 0, true)).toEqual(nothing);
    expect(judgedAnything([])).toBe(false);
    expect(judgedAnything([finding('unknown')])).toBe(false);
    for (const status of ['pass', 'warn', 'fail'] as const) {
      expect(judgedAnything([finding('unknown'), finding(status)])).toBe(true);
    }
    // One check that was judged decides.
    expect(verdict([finding('unknown'), finding('pass')], 90, false).passed).toBe(true);
  });

  it('builds findings with the page id and weight of their list', () => {
    const list = new FindingList('probe', 2);
    list.add('a', 'pass');
    list.equal('b', 'x', 'y', true);
    list.check('c', true, false, 'seen');
    list.add('d', 'warn', { weight: 0, observed: 'o', expected: 'e' });
    expect(list.findings).toEqual([
      {
        page: 'probe',
        check: 'a',
        status: 'pass',
        hard: false,
        weight: 2,
        observed: null,
        expected: null,
      },
      {
        page: 'probe',
        check: 'b',
        status: 'fail',
        hard: true,
        weight: 2,
        observed: 'x',
        expected: 'y',
      },
      {
        page: 'probe',
        check: 'c',
        status: 'pass',
        hard: false,
        weight: 2,
        observed: 'seen',
        expected: null,
      },
      {
        page: 'probe',
        check: 'd',
        status: 'warn',
        hard: false,
        weight: 0,
        observed: 'o',
        expected: 'e',
      },
    ]);
  });
});

describe('the coherence probe', () => {
  it('passes an honest Linux persona in every scope', () => {
    const findings = judgeProbe(report(), expected, 'probe', 1);
    expect(failed(findings)).toEqual([]);
    expect(findings.every((finding) => finding.status === 'pass')).toBe(true);
    expect(findings.map((finding) => finding.check)).toEqual(
      expect.arrayContaining([
        'automation.webdriver',
        'automation.console_getter',
        'automation.native_getters',
        'probe.complete',
        'os.window',
        'os.worker',
        'os.blob_worker',
        'browser_major.iframe_srcdoc',
        'timezone.iframe_blank',
        'languages.iframe_same_origin',
        'coherence.user_agent',
        'coherence.platform',
        'coherence.hint_platform',
        'coherence.hardware_concurrency',
        'coherence.device_memory',
        'coherence.webgl',
        'webgl.available',
        'headers.navigation.user_agent',
        'headers.navigation.platform',
        'headers.navigation.cache',
        'headers.worker_fetch.user_agent',
      ]),
    );
    expect(verdict(findings, 90, true)).toEqual({ score: 100, passed: true, complete: true });
  });

  it('fails a Windows claim that its own workers contradict', () => {
    // What Chrome 155 on Linux shows under a user-agent override: the
    // window and the iframes say Windows, a worker keeps the Linux platform
    // and the host's processor count.
    const windows = scope({
      user_agent: WINDOWS_UA,
      platform: 'Win32',
      uad_platform: 'Windows',
      hardware_concurrency: 4,
      high_entropy: {
        platform: 'Windows',
        platform_version: '19.0.0',
        architecture: 'x86',
        bitness: '64',
        ua_full_version: '155.0.8059.39',
      },
    });
    const inWorker = { ...windows, platform: 'Linux x86_64', hardware_concurrency: 32 };
    const windowsHeaders: [string, string][] = [
      ['sec-ch-ua-platform', '"Windows"'],
      ['User-Agent', WINDOWS_UA],
    ];
    const findings = judgeProbe(
      report((value) => {
        value.scopes = {
          window: windows,
          iframe_same_origin: windows,
          iframe_srcdoc: windows,
          iframe_blank: windows,
          worker: inWorker,
          blob_worker: inWorker,
        };
        value.requests = {
          navigation: windowsHeaders,
          iframe: windowsHeaders,
          fetch: windowsHeaders,
          worker_script: [['User-Agent', WINDOWS_UA]],
          worker_fetch: [['User-Agent', WINDOWS_UA]],
        };
      }),
      { ...expected, claimed_os: 'windows' },
      'probe',
      1,
    );
    expect(hardFailed(findings).sort()).toEqual([
      'coherence.hardware_concurrency',
      'coherence.platform',
      'os.blob_worker',
      'os.worker',
      // The renderer is Mesa's: a Linux one under a Windows claim.
      'webgl.os',
    ]);
    expect(findings.find((finding) => finding.check === 'coherence.platform')?.observed).toContain(
      'worker=Linux x86_64',
    );
    expect(findings.find((finding) => finding.check === 'os.window')?.status).toBe('pass');
    expect(verdict(findings, 90, true).passed).toBe(false);
  });

  it.each<[string, (report: ProbeReport) => void, string[]]>([
    [
      'navigator.webdriver',
      (value) => (value.automation.webdriver = true),
      ['automation.webdriver'],
    ],
    [
      'a missing webdriver flag',
      (value) => (value.automation.webdriver = null),
      ['automation.webdriver'],
    ],
    [
      'a console getter read',
      (value) => (value.automation.console_stack_reads = 1),
      ['automation.console_getter'],
    ],
    [
      'a replaced getter',
      (value) => (value.automation.getters_native = false),
      ['automation.native_getters'],
    ],
    [
      'a getter that accepts any receiver',
      (value) => (value.automation.illegal_invocation_throws = false),
      ['automation.native_getters'],
    ],
    [
      'an own property on navigator',
      (value) => (value.automation.navigator_own_properties = ['userAgent']),
      ['automation.native_getters'],
    ],
    ['another time zone', (value) => (value.scopes.window.timezone = 'UTC'), ['timezone.window']],
    [
      'other languages in a worker',
      (value) => (value.scopes.worker = scope({ languages: ['en-US', 'en'] })),
      ['languages.worker'],
    ],
    [
      'another browser major',
      (value) => (value.scopes.window.user_agent = LINUX_UA.replace('155', '147')),
      // Every request header is compared with the window's user agent.
      [
        'browser_major.window',
        'coherence.user_agent',
        'headers.navigation.user_agent',
        'headers.iframe.user_agent',
        'headers.fetch.user_agent',
        'headers.worker_script.user_agent',
        'headers.worker_fetch.user_agent',
      ],
    ],
    [
      'another full version',
      (value) =>
        (value.scopes.window.high_entropy = {
          ...HIGH_ENTROPY,
          ua_full_version: '147.0.7727.137',
        }),
      ['browser_major.window'],
    ],
    [
      'a client-hint platform that differs',
      (value) => (value.scopes.window.uad_platform = 'Windows'),
      ['os.window', 'coherence.hint_platform'],
    ],
    [
      'a high-entropy platform that differs',
      (value) => (value.scopes.window.high_entropy = { ...HIGH_ENTROPY, platform: 'macOS' }),
      ['os.window'],
    ],
    [
      'a worker with another renderer',
      (value) =>
        (value.scopes.worker = scope({
          webgl: {
            vendor: 'Google Inc.',
            renderer: 'SwiftShader',
            plain_renderer: null,
            version: null,
            shading_language: null,
            max_texture_size: null,
            extensions: null,
          },
        })),
      ['coherence.webgl'],
    ],
    [
      'a worker with another memory size',
      (value) => (value.scopes.worker = scope({ device_memory: 8 })),
      ['coherence.device_memory'],
    ],
    [
      'a header that names another platform',
      (value) =>
        (value.requests.fetch = [
          ['sec-ch-ua-platform', '"Windows"'],
          ['user-agent', LINUX_UA],
        ]),
      ['headers.fetch.platform'],
    ],
    [
      'a header with another user agent',
      (value) => (value.requests.worker_script = [['user-agent', WINDOWS_UA]]),
      ['headers.worker_script.user_agent'],
    ],
    [
      'forced cache headers',
      (value) =>
        (value.requests.navigation = [
          ...navigationHeaders,
          ['Pragma', 'no-cache'],
          ['Cache-Control', 'no-cache'],
        ]),
      ['headers.navigation.cache'],
    ],
  ])('fails hard on %s', (_label, change, checks) => {
    const findings = judgeProbe(report(change), expected, 'probe', 1);
    expect(hardFailed(findings).sort()).toEqual([...checks].sort());
  });

  it('warns about a scope that did not report and about a missing WebGL, and fails nothing', () => {
    const findings = judgeProbe(
      report((value) => {
        value.scopes.worker = null;
        value.scopes.blob_worker = scope({ error: 'SecurityError: workers are blocked' });
        value.scopes.iframe_blank = scope({ user_agent: null });
        value.scopes.window.webgl = null;
        value.scopes.iframe_same_origin = scope({ webgl: null });
        value.scopes.iframe_srcdoc = scope({ webgl: null });
      }),
      expected,
      'probe',
      1,
    );
    expect(failed(findings)).toEqual([]);
    const warned = findings.filter((finding) => finding.status === 'warn');
    expect(warned.map((finding) => finding.check)).toEqual([
      'scope.iframe_blank',
      'scope.worker',
      'scope.blob_worker',
      'webgl.available',
    ]);
    expect(warned[2]?.observed).toBe('SecurityError: workers are blocked');
    expect(verdict(findings, 90, true).passed).toBe(true);
  });

  it('judges a probe on a static host, which cannot tell request headers', () => {
    const findings = judgeProbe(
      report((value) => {
        value.requests = {
          navigation: null,
          iframe: null,
          fetch: null,
          worker_script: null,
          worker_fetch: null,
        };
      }),
      expected,
      'probe',
      1,
    );
    expect(findings.some((finding) => finding.check.startsWith('headers.'))).toBe(false);
    expect(failed(findings)).toEqual([]);
  });

  it('needs two reporting scopes to compare them', () => {
    const findings = judgeProbe(
      report((value) => {
        value.scopes = {
          window: scope({
            platform: null,
            uad_platform: null,
            high_entropy: null,
            hardware_concurrency: null,
            device_memory: null,
          }),
          iframe_same_origin: null,
          iframe_srcdoc: null,
          iframe_blank: null,
          worker: null,
          blob_worker: null,
        };
      }),
      expected,
      'probe',
      1,
    );
    expect(findings.some((finding) => finding.check.startsWith('coherence.'))).toBe(false);
    // Without a platform to read, the user agent alone cannot carry the claim.
    expect(hardFailed(findings)).toEqual(['os.window']);
  });

  it('reads a report from JSON, tolerates odd values and refuses what is none', () => {
    const json = JSON.stringify(report());
    expect(parseProbeReport(json)).toEqual(report());
    const odd = JSON.parse(json) as { scopes: { window: Record<string, unknown> }; extra?: number };
    odd.scopes.window['hardware_concurrency'] = 'eight';
    odd.scopes.window['languages'] = 'de';
    odd.extra = 1;
    const parsed = parseProbeReport(JSON.stringify(odd));
    expect(parsed?.scopes.window.hardware_concurrency).toBeNull();
    expect(parsed?.scopes.window.languages).toBeNull();
    expect(parseProbeReport('{"kage_probe":2}')).toBeNull();
    expect(parseProbeReport('not json')).toBeNull();
  });
});

describe('the fingerprint echo', () => {
  const headers = [
    ['sec-ch-ua', '"Google Chrome";v="155"'],
    ['sec-ch-ua-platform', '"Linux"'],
    ['user-agent', LINUX_UA],
    ['accept', 'text/html'],
  ];
  const answer = (change: Record<string, unknown> = {}) =>
    JSON.stringify({
      echo: 'kage-echo',
      version: 1,
      http_version: 'h2',
      tls: { ja4: 't13d1517h2_8daaf6152771_aaaaaaaaaaaa' },
      http2: { akamai: '1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p', headers },
      ...change,
    });
  const capture = {
    ja4: 't13d1517h2_8daaf6152771_aaaaaaaaaaaa',
    akamai: '1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p',
    headers: ['sec-ch-ua', 'sec-ch-ua-platform', 'user-agent', 'accept'],
  };

  it('passes a browser that equals its recorded capture', () => {
    const findings = judgeEcho(answer(), expected, capture, 'echo', 2) ?? [];
    expect(failed(findings)).toEqual([]);
    expect(findings.map((finding) => finding.check)).toEqual([
      'echo.http_version',
      'echo.ja4',
      'echo.akamai',
      'echo.header_order',
      'echo.user_agent_os',
      'echo.user_agent_major',
      'echo.hint_platform',
      'echo.cache_headers',
    ]);
    expect(findings.every((finding) => finding.weight === 2 && finding.hard)).toBe(true);
  });

  it.each<[string, Record<string, unknown>, string[]]>([
    ['another JA4', { tls: { ja4: 't13d1516h2_8daaf6152771_d8a2da3f94cd' } }, ['echo.ja4']],
    [
      'another HTTP/2 fingerprint',
      { http2: { akamai: '1:65536|0|0|m,p,a,s', headers } },
      ['echo.akamai'],
    ],
    [
      'another header order',
      { http2: { akamai: capture.akamai, headers: [...headers].reverse() } },
      ['echo.header_order'],
    ],
    [
      'forced cache headers',
      { http2: { akamai: capture.akamai, headers: [['pragma', 'no-cache'], ...headers] } },
      ['echo.header_order', 'echo.cache_headers'],
    ],
    [
      'HTTP/1.1',
      {
        http_version: 'http/1.1',
        http2: null,
        http1: { headers: headers.map(([name, value]) => [name, value]) },
      },
      ['echo.http_version', 'echo.akamai'],
    ],
    [
      'another platform hint',
      {
        http2: {
          akamai: capture.akamai,
          headers: headers.map(([name, value]) =>
            name === 'sec-ch-ua-platform' ? [name, '"Windows"'] : [name, value],
          ),
        },
      },
      ['echo.hint_platform'],
    ],
    [
      'another user agent',
      {
        http2: {
          akamai: capture.akamai,
          headers: headers.map(([name, value]) =>
            name === 'user-agent' ? [name, WINDOWS_UA.replace('155', '147')] : [name, value],
          ),
        },
      },
      ['echo.user_agent_os', 'echo.user_agent_major'],
    ],
  ])('fails hard on %s', (_label, change, checks) => {
    expect(
      hardFailed(judgeEcho(answer(change), expected, capture, 'echo', 1) ?? []).sort(),
    ).toEqual([...checks].sort());
  });

  it('only reports the transport when there is no capture to compare with', () => {
    const findings = judgeEcho(answer(), expected, null, 'echo', 1) ?? [];
    const transport = findings.filter((finding) =>
      ['echo.ja4', 'echo.akamai', 'echo.header_order'].includes(finding.check),
    );
    expect(transport.map((finding) => [finding.status, finding.weight, finding.expected])).toEqual([
      ['pass', 0, null],
      ['pass', 0, null],
      ['pass', 0, null],
    ]);
    expect(transport[0]?.observed).toBe('t13d1517h2_8daaf6152771_aaaaaaaaaaaa');
    expect(failed(findings)).toEqual([]);
  });

  it('judges an answer without a platform hint and without headers', () => {
    const findings =
      judgeEcho(
        answer({ http2: { akamai: capture.akamai, headers: [] } }),
        expected,
        null,
        'echo',
        1,
      ) ?? [];
    expect(findings.some((finding) => finding.check === 'echo.hint_platform')).toBe(false);
    expect(hardFailed(findings).sort()).toEqual(['echo.user_agent_major', 'echo.user_agent_os']);
  });

  it('refuses what is not an answer of the echo', () => {
    expect(judgeEcho('<html>', expected, capture, 'echo', 1)).toBeNull();
    expect(judgeEcho('{"echo":"other"}', expected, capture, 'echo', 1)).toBeNull();
  });
});

describe('bot.sannysoft.com', () => {
  const rows = [
    { cells: ['Test Name', 'Result'], classes: ['', ''] },
    { cells: ['User Agent (Old)', LINUX_UA], classes: ['', 'result passed'] },
    { cells: ['WebDriver (New)', 'missing (passed)'], classes: ['', 'passed'] },
    { cells: ['WebGL Renderer', 'ANGLE (Mesa, llvmpipe)'], classes: ['', 'warn'] },
    { cells: ['HEADCHR_PERMISSIONS', 'ok', '{"x":1}'], classes: ['', 'passed', 'details'] },
    { cells: ['WebDriver (New)', 'duplicate row'], classes: ['', 'failed'] },
    { cells: ['', 'no name'], classes: ['', 'passed'] },
  ];

  it('turns each result row into a finding and marks automation rows as hard', () => {
    expect(judgeSannysoft(rows, 'sannysoft', 1)).toEqual([
      {
        page: 'sannysoft',
        check: 'sannysoft.User Agent (Old)',
        status: 'pass',
        hard: false,
        weight: 1,
        observed: LINUX_UA,
        expected: null,
      },
      {
        page: 'sannysoft',
        check: 'sannysoft.WebDriver (New)',
        status: 'pass',
        hard: true,
        weight: 1,
        observed: 'missing (passed)',
        expected: null,
      },
      {
        page: 'sannysoft',
        check: 'sannysoft.WebGL Renderer',
        status: 'warn',
        hard: false,
        weight: 1,
        observed: 'ANGLE (Mesa, llvmpipe)',
        expected: null,
      },
      {
        page: 'sannysoft',
        check: 'sannysoft.HEADCHR_PERMISSIONS',
        status: 'pass',
        hard: true,
        weight: 1,
        observed: 'ok',
        expected: null,
      },
    ]);
  });

  it('fails hard on a red automation row and softly on another red row', () => {
    const findings =
      judgeSannysoft(
        [
          { cells: ['WebDriver Advanced', 'failed'], classes: ['', 'failed'] },
          { cells: ['Broken Image Dimensions', '0x0'], classes: ['', 'failed'] },
        ],
        'sannysoft',
        1,
      ) ?? [];
    expect(hardFailed(findings)).toEqual(['sannysoft.WebDriver Advanced']);
    expect(failed(findings)).toHaveLength(2);
  });

  it('reads the Chrome row by the browser the page saw: a Firefox has no Chrome object', () => {
    const firefoxUa =
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:152.0) Gecko/20100101 Firefox/152.0';
    const page = (userAgent: string, cell: string, painted: string) =>
      judgeSannysoft(
        [
          { cells: ['User Agent (Old)', userAgent], classes: ['', 'result passed'] },
          { cells: ['WebDriver (New)', 'missing (passed)'], classes: ['', 'passed'] },
          { cells: ['Chrome (New)', cell], classes: ['', painted] },
          { cells: ['HEADCHR_CHROME_OBJ', 'ok'], classes: ['', 'passed'] },
        ],
        'sannysoft',
        1,
      ) ?? [];
    const row = (findings: readonly Finding[]) =>
      findings.find((finding) => finding.check === 'sannysoft.Chrome (New)');

    // What every real Firefox shows: the page paints it red, and it is right.
    const genuine = page(firefoxUa, 'missing (failed)', 'failed');
    expect(row(genuine)).toEqual({
      page: 'sannysoft',
      check: 'sannysoft.Chrome (New)',
      status: 'pass',
      hard: true,
      weight: 1,
      observed: 'missing (failed)',
      expected: 'missing: a Firefox has no chrome object',
    });
    expect(hardFailed(genuine)).toEqual([]);
    // A Firefox with a Chrome object has been tampered with.
    expect(hardFailed(page(firefoxUa, 'present (passed)', 'passed'))).toEqual([
      'sannysoft.Chrome (New)',
    ]);
    // A Chrome is judged as the page paints it, and so is every other row.
    expect(hardFailed(page(LINUX_UA, 'missing (failed)', 'failed'))).toEqual([
      'sannysoft.Chrome (New)',
    ]);
    expect(row(page(LINUX_UA, 'present (passed)', 'passed'))).toMatchObject({
      status: 'pass',
      expected: null,
    });
    expect(genuine.filter((finding) => finding.check !== 'sannysoft.Chrome (New)')).toEqual(
      page(LINUX_UA, 'present (passed)', 'passed')
        .filter((finding) => finding.check !== 'sannysoft.Chrome (New)')
        .map((finding) =>
          finding.check === 'sannysoft.User Agent (Old)'
            ? { ...finding, observed: firefoxUa }
            : finding,
        ),
    );
  });

  it('is unparsed without a single result row', () => {
    expect(judgeSannysoft([], 'sannysoft', 1)).toBeNull();
    expect(judgeSannysoft([{ cells: ['a', 'b'], classes: ['', ''] }], 'sannysoft', 1)).toBeNull();
  });
});

describe('CreepJS', () => {
  it('reads the three shares in the order CreepJS prints them', () => {
    const text =
      'Headless\nchromium: true\n31% like headless: noTaskbar, hasSwiftShader\n0% headless:\n0% stealth:\nlies: none';
    expect(judgeCreepjs(text, 'creepjs', 1)).toEqual([
      {
        page: 'creepjs',
        check: 'creepjs.headless',
        status: 'pass',
        hard: true,
        weight: 1,
        observed: '0%',
        expected: '0%',
      },
      {
        page: 'creepjs',
        check: 'creepjs.stealth',
        status: 'pass',
        hard: true,
        weight: 1,
        observed: '0%',
        expected: '0%',
      },
      {
        page: 'creepjs',
        check: 'creepjs.like_headless',
        status: 'pass',
        hard: false,
        weight: 0.25,
        observed: '31%',
        expected: 'at most 50%',
      },
      {
        page: 'creepjs',
        check: 'creepjs.lies',
        status: 'pass',
        hard: false,
        weight: 1,
        observed: '0',
        expected: '0',
      },
    ]);
  });

  it('reads the label-first wording too and does not take "like headless" for "headless"', () => {
    const findings =
      judgeCreepjs(
        'like headless: 56%\nheadless: 33%\nstealth: 20.5%\nlies (3): navigator.userAgent',
        'creepjs',
        1,
      ) ?? [];
    expect(findings.map((finding) => [finding.check, finding.status, finding.observed])).toEqual([
      ['creepjs.headless', 'fail', '33%'],
      ['creepjs.stealth', 'fail', '20.5%'],
      ['creepjs.like_headless', 'warn', '56%'],
      ['creepjs.lies', 'fail', '3'],
    ]);
    expect(hardFailed(findings)).toEqual(['creepjs.headless', 'creepjs.stealth']);
  });

  it.each<[string, string | null, string | null, string | null]>([
    ['0% headless\n0% stealth\nlies: none', '0%', '0%', '0'],
    ['1000% headless\n0.125 % stealth\nlies : none', '1000%', '0.125%', '0'],
    ['headless: 1000%\nstealth:0.125%\nlies none', '1000%', '0.125%', '0'],
    ['v1.20% headless\nx3% stealth\nlies (12)', '1.2%', '3%', '12'],
    ['5 0% headless\n.5% stealth\nliesnone', '0%', '5%', '0'],
    ['1% like headless 2% headless\nstealth % 3\nlies ( 1)', '2%', null, null],
  ])('reads a number whole, from its first digit: %j', (text, headless, stealth, lies) => {
    const findings = judgeCreepjs(text, 'creepjs', 1) ?? [];
    const observed = (check: string) =>
      findings.find((finding) => finding.check === check)?.observed ?? null;
    expect(observed('creepjs.headless')).toBe(headless);
    expect(observed('creepjs.stealth')).toBe(stealth);
    expect(observed('creepjs.lies')).toBe(lies);
  });

  it('marks a share it cannot read as unknown and omits what the page does not print', () => {
    const findings = judgeCreepjs('0% headless', 'creepjs', 1) ?? [];
    expect(findings.map((finding) => [finding.check, finding.status])).toEqual([
      ['creepjs.headless', 'pass'],
      ['creepjs.stealth', 'unknown'],
    ]);
  });

  // F23: what each engine's browser shows with nothing wrong is recorded; a rise above it
  // is a warning at the engine's own threshold, where the one of 50 % saw none.
  it('judges "like headless" at the threshold the page names, on recorded reports', async () => {
    const recorded = (name: string) =>
      readFile(
        new URL(`../../../../../tests/fixtures/selftest/creepjs/${name}.txt`, import.meta.url),
        'utf8',
      );
    const judged = async (name: string, warnAbove?: number) => {
      const finding = (judgeCreepjs(await recorded(name), 'creepjs', 1, warnAbove) ?? []).find(
        ({ check }) => check === 'creepjs.like_headless',
      );
      return [finding?.status, finding?.observed, finding?.expected];
    };
    const chrome = 'chromium-155-2026-10-19';
    const chromeBefore = 'chromium-155-2026-10-09';
    const firefox = 'firefox-156-2026-10-18';
    const chromeShows =
      '38% (hasKnownBgColor, prefersLightColor, noWebShare, noContentIndex, noContactsManager, noDownlinkMax)';
    const chromeBeforeShows =
      '44% (hasKnownBgColor, prefersLightColor, noTaskbar, noWebShare, noContentIndex, noContactsManager, noDownlinkMax)';
    expect(await judged(chrome, 40)).toEqual(['pass', chromeShows, 'at most 40%']);
    // One trait more, as Chrome showed it before the launch-switch audit.
    expect(await judged(chromeBefore, 40)).toEqual(['warn', chromeBeforeShows, 'at most 40%']);
    expect(await judged(firefox, 10)).toEqual(['pass', '6% (prefersLightColor)', 'at most 10%']);
    // What is ordinary for Chrome is a rise for a Firefox.
    expect(await judged(chrome, 10)).toEqual(['warn', chromeShows, 'at most 10%']);
    // The threshold itself is still allowed, and without one the old 50 % stands.
    expect((await judged(chrome, 38))[0]).toBe('pass');
    expect(await judged(chromeBefore)).toEqual(['pass', chromeBeforeShows, 'at most 50%']);
  });

  it('names the entries behind "like headless" from the hash the page prints', () => {
    const shown = (line: string) =>
      (judgeCreepjs(`${line}\n0% headless: 52defe05\n0% stealth: 0c019315`, 'creepjs', 1, 10) ?? [])
        .filter(({ check }) => check === 'creepjs.like_headless')
        .map(({ status, observed }) => [status, observed])[0];
    expect(shown('13% like headless: 46931c61')).toEqual(['warn', '13% (noPlugins, noMimeTypes)']);
    expect(shown('6% like headless: 05afaeba')).toEqual(['pass', '6% (hasSwiftShader)']);
    expect(shown('0% like headless: bada4467')).toEqual(['pass', '0% (none)']);
    // A page with other entries, or a hash of another share, names none, and says which hash it was.
    expect(shown('13% like headless: 00000000')).toEqual([
      'warn',
      '13% (entries unknown, hash 00000000)',
    ]);
    expect(shown('6% like headless: 46931c61')).toEqual([
      'pass',
      '6% (entries unknown, hash 46931c61)',
    ]);
    // Without a hash the share stands alone.
    expect(shown('13% like headless: noTaskbar')).toEqual(['warn', '13%']);
    expect(shown('like headless: 13%')).toEqual(['warn', '13%']);
  });

  it('is unparsed when neither share is there', () => {
    expect(judgeCreepjs('Loading...', 'creepjs', 1)).toBeNull();
    expect(judgeCreepjs('42% like headless', 'creepjs', 1)).toBeNull();
  });
});

describe('a generic page', () => {
  it('applies each rule to the text', () => {
    const findings = judgeGeneric(
      'Your browser looks fine. Trust score: 97',
      [
        { check: 'not_a_bot', pattern: 'you are (a )?bot', expect: 'no_match', hard: true },
        { check: 'trust', pattern: 'trust score: (9\\d|100)', expect: 'match', hard: false },
        { check: 'flagged', pattern: 'looks fine', expect: 'no_match', hard: true },
        { check: 'missing', pattern: 'verified', expect: 'match', hard: false },
        { check: 'broken', pattern: '(', expect: 'match', hard: true },
      ],
      'custom',
      1,
    );
    expect(
      findings.map((finding) => [finding.check, finding.status, finding.hard, finding.observed]),
    ).toEqual([
      ['not_a_bot', 'pass', true, null],
      ['trust', 'pass', false, 'Trust score: 97'],
      ['flagged', 'fail', true, 'looks fine'],
      ['missing', 'fail', false, null],
      ['broken', 'unknown', false, 'the pattern is not a regular expression'],
    ]);
    expect(judgeGeneric('x', [], 'custom', 1)).toEqual([]);
  });
});

describe('runSelftest', () => {
  const loaded = (change: Partial<LoadedPage> = {}): LoadedPage => ({
    httpStatus: 200,
    text: 'page text',
    rows: [],
    published: null,
    screenshot: Buffer.from('png'),
    ...change,
  });

  /** What the driver answers a page with: one answer, or one per load in turn. */
  type Answer = LoadedPage | Error;

  async function run(
    pages: SelftestPage[] | undefined,
    answers: Record<string, Answer | Answer[]>,
    request: Record<string, unknown> = {},
  ) {
    const root = await mkdtemp(path.join(tmpdir(), 'kage-selftest-'));
    const calls: {
      id: string;
      settleMs: number;
      timeoutMs: number;
      publishedSelector: string | null;
    }[] = [];
    const pauses: number[] = [];
    const driver: SelftestDriver = {
      load: (page, options) => {
        calls.push({ id: page.id, ...options });
        const given = answers[page.id];
        const answer = Array.isArray(given)
          ? given[calls.filter((call) => call.id === page.id).length - 1]
          : given;
        if (answer === undefined || answer instanceof Error) {
          return Promise.reject(answer ?? new Error('no such page'));
        }
        return Promise.resolve(answer);
      },
    };
    let tick = 0;
    const response = await runSelftest(
      driver,
      { ...(pages === undefined ? {} : { pages }), expected, ...request },
      {
        artifacts: new ArtifactWriter(root),
        artifactPrefix: 'selftests/run-1',
        defaultPages: [{ id: 'probe', url: 'https://echo.example.org/probe/', kind: 'probe' }],
        now: () => new Date(Date.UTC(2026, 9, 9, 12, 0, tick++)),
        sleep: (ms) => {
          pauses.push(ms);
          return Promise.resolve();
        },
      },
    );
    return { response, calls, pauses, root };
  }

  /** What a driver throws when the navigation to a page failed. */
  const didNotArrive = (
    code: 'timeout' | 'proxy_failed' | 'navigation_failed' | 'aborted',
    message: string,
  ) => new NavigationFailed({ code, message, net_error: null }, new Error(message));

  it('loads the configured pages when the request names none', async () => {
    const { response, calls, root } = await run(undefined, {
      probe: loaded({ published: JSON.stringify(report()) }),
    });
    expect(calls).toEqual([
      { id: 'probe', settleMs: 0, timeoutMs: 45_000, publishedSelector: PROBE_REPORT_SELECTOR },
    ]);
    expect(response).toMatchObject({ passed: true, complete: true, score: 100, min_score: 90 });
    expect(response.pages).toEqual([
      {
        id: 'probe',
        url: 'https://echo.example.org/probe/',
        kind: 'probe',
        status: 'ok',
        http_status: 200,
        duration_ms: 1000,
        attempts: 1,
        text: expect.objectContaining({
          path: 'selftests/run-1/probe.txt',
          content_type: 'text/plain; charset=utf-8',
        }) as unknown,
        screenshot: expect.objectContaining({
          path: 'selftests/run-1/probe.png',
          bytes: 3,
        }) as unknown,
      },
    ]);
    // The evidence of a probe is the report it published.
    expect(
      JSON.parse(await readFile(path.join(root, 'selftests/run-1/probe.txt'), 'utf8')),
    ).toMatchObject({ kage_probe: 1 });
    expect(response.started_at).toBe('2026-10-09T12:00:00.000Z');
    expect(new Date(response.finished_at).getTime()).toBeGreaterThan(
      new Date(response.started_at).getTime(),
    );
  });

  it('judges each kind with its judge and keeps going after a page that fails', async () => {
    const pages: SelftestPage[] = [
      { id: 'sanny', url: 'https://bot.sannysoft.com/', kind: 'sannysoft', weight: 3 },
      {
        id: 'creep',
        url: 'https://abrahamjuliot.github.io/creepjs/',
        kind: 'creepjs',
        settle_ms: 100,
      },
      { id: 'echo', url: 'https://echo.example.org/', kind: 'echo' },
      {
        id: 'custom',
        url: 'https://d.example.org/',
        kind: 'generic',
        rules: [{ check: 'ok', pattern: 'page', expect: 'match', hard: false }],
      },
      { id: 'bare', url: 'https://e.example.org/', kind: 'generic' },
      { id: 'down', url: 'https://down.example.org/', kind: 'creepjs' },
      { id: 'changed', url: 'https://changed.example.org/', kind: 'sannysoft' },
      { id: 'probe', url: 'https://echo.example.org/probe/', kind: 'probe' },
    ];
    const { response, calls } = await run(
      pages,
      {
        sanny: loaded({
          rows: [{ cells: ['WebDriver (New)', 'present (failed)'], classes: ['', 'failed'] }],
        }),
        creep: loaded({ text: '0% headless\n0% stealth', screenshot: null }),
        echo: loaded({
          text:
            '{"echo":"kage-echo","http_version":"h2","tls":{"ja4":"x"},"http2":{"akamai":"y","headers":[["user-agent","' +
            LINUX_UA +
            '"]]}}',
        }),
        custom: loaded(),
        bare: loaded(),
        down: new Error(
          'net::ERR_TUNNEL_CONNECTION_FAILED at https://down.example.org/\nCall log: ...',
        ),
        changed: loaded(),
        probe: loaded({ published: null }),
      },
      { min_score: 50, timeout_ms: 5000 },
    );
    expect(calls.map((call) => [call.id, call.settleMs, call.timeoutMs])).toEqual([
      ['sanny', DEFAULT_SETTLE_MS.sannysoft, 5000],
      ['creep', 100, 5000],
      ['echo', 0, 5000],
      ['custom', DEFAULT_SETTLE_MS.generic, 5000],
      ['bare', DEFAULT_SETTLE_MS.generic, 5000],
      ['down', DEFAULT_SETTLE_MS.creepjs, 5000],
      ['changed', DEFAULT_SETTLE_MS.sannysoft, 5000],
      ['probe', 0, 5000],
    ]);
    expect(response.pages.map((page) => [page.id, page.status, page.http_status])).toEqual([
      ['sanny', 'ok', 200],
      ['creep', 'ok', 200],
      ['echo', 'ok', 200],
      ['custom', 'ok', 200],
      ['bare', 'ok', 200],
      ['down', 'unreachable', null],
      ['changed', 'unparsed', 200],
      ['probe', 'unparsed', 200],
    ]);
    expect(response.pages[1]?.screenshot).toBeNull();
    expect(response.pages[5]).toMatchObject({ text: null, screenshot: null });
    const unknowns = response.findings.filter((finding) => finding.status === 'unknown');
    expect(unknowns.map((finding) => [finding.page, finding.check, finding.observed])).toEqual([
      ['down', 'page', 'net::ERR_TUNNEL_CONNECTION_FAILED at https://down.example.org/'],
      ['changed', 'page', 'the page did not look as its kind expects'],
      ['probe', 'page', 'the page did not look as its kind expects'],
    ]);
    // The red WebDriver row is a hard failure: the run fails although the score is above the threshold.
    expect(response.findings.find((finding) => finding.page === 'sanny')).toMatchObject({
      hard: true,
      status: 'fail',
      weight: 3,
    });
    expect(response.score).toBeGreaterThanOrEqual(50);
    expect(response).toMatchObject({ passed: false, complete: false, min_score: 50 });
  });

  it('neither fails nor passes a persona for an outage of every test site (F77)', async () => {
    const { response } = await run(
      [{ id: 'down', url: 'https://down.example.org/', kind: 'creepjs' }],
      {},
    );
    expect(response).toMatchObject({ passed: false, complete: false, score: 100 });
    expect(response.findings).toHaveLength(1);
    // What tells it from a failure: nothing was judged.
    expect(judgedAnything(response.findings)).toBe(false);
  });

  it('judges a creepjs page at the threshold the request names for it (F23)', async () => {
    const text = '44% like headless: 28f22dbe\n0% headless: 52defe05\n0% stealth: 0c019315';
    const url = 'https://abrahamjuliot.github.io/creepjs/';
    const { response } = await run(
      [
        { id: 'strict', url, kind: 'creepjs', like_headless_warn: 40 },
        { id: 'default', url, kind: 'creepjs' },
      ],
      { strict: loaded({ text }), default: loaded({ text }) },
    );
    expect(
      response.findings
        .filter((finding) => finding.check === 'creepjs.like_headless')
        .map((finding) => [finding.page, finding.status, finding.expected]),
    ).toEqual([
      ['strict', 'warn', 'at most 40%'],
      ['default', 'pass', 'at most 50%'],
    ]);
    expect(response).toMatchObject({ passed: true, complete: true, score: 97.2 });
  });

  it('fails no run of a creepjs page alone for "like headless" (F23)', async () => {
    const page = {
      id: 'creepjs',
      url: 'https://creepjs.example/',
      kind: 'creepjs' as const,
      like_headless_warn: 40,
    };
    const alone = async (text: string) =>
      (await run([page], { creepjs: loaded({ text }) })).response;
    const like = '100% like headless: 28f22dbe';
    expect(await alone(`${like}\n0% headless: 52defe05\n0% stealth: 0c019315`)).toMatchObject({
      passed: true,
      complete: true,
      score: 94.4,
    });
    // The other two are what a run fails on, and one of them alone may be read.
    expect(await alone(`${like}\n0% headless: 52defe05`)).toMatchObject({
      passed: true,
      score: 90,
    });
    expect(await alone(`${like}\n33% headless: 52defe05\n0% stealth: 0c019315`)).toMatchObject({
      passed: false,
    });
  });

  // F95: the first nightly live run (2026-10-30) lost its verdict on one page
  // whose navigation timed out through one proxy, while the same page loaded
  // through the other and every other check passed.
  it('loads a page that did not arrive once more after a pause, and judges it as a first load', async () => {
    const pages: SelftestPage[] = [
      { id: 'sanny', url: 'https://bot.sannysoft.com/', kind: 'sannysoft' },
      { id: 'creep', url: 'https://abrahamjuliot.github.io/creepjs/', kind: 'creepjs' },
    ];
    const { response, calls, pauses } = await run(
      pages,
      {
        sanny: [
          didNotArrive('timeout', 'page.goto: Timeout 45000ms exceeded.'),
          loaded({
            rows: [{ cells: ['WebDriver (New)', 'missing (passed)'], classes: ['', 'passed'] }],
          }),
        ],
        creep: loaded({ text: '0% headless\n0% stealth' }),
      },
      { timeout_ms: 45_000 },
    );
    // The same page, the same options, after the fixed pause; the other page once.
    expect(calls.map((call) => [call.id, call.timeoutMs])).toEqual([
      ['sanny', 45_000],
      ['sanny', 45_000],
      ['creep', 45_000],
    ]);
    expect(pauses).toEqual([SELFTEST_RETRY_PAUSE_MS]);
    expect(response.pages.map((page) => [page.id, page.status, page.attempts])).toEqual([
      ['sanny', 'ok', 2],
      ['creep', 'ok', 1],
    ]);
    // Judged by what the second load showed, with nothing unknown left of the first.
    expect(
      response.findings.map((finding) => [finding.page, finding.check, finding.status]),
    ).toEqual([
      ['sanny', 'sannysoft.WebDriver (New)', 'pass'],
      ['creep', 'creepjs.headless', 'pass'],
      ['creep', 'creepjs.stealth', 'pass'],
    ]);
    expect(response).toMatchObject({ passed: true, complete: true, score: 100 });
  });

  it('gives a page up after its second navigation failure, and says it tried twice', async () => {
    const { response, calls, pauses } = await run(
      [
        { id: 'sanny', url: 'https://bot.sannysoft.com/', kind: 'sannysoft' },
        { id: 'probe', url: 'https://echo.example.org/probe/', kind: 'probe' },
      ],
      {
        sanny: [
          didNotArrive('timeout', 'page.goto: Timeout 45000ms exceeded.'),
          didNotArrive(
            'proxy_failed',
            'page.goto: net::ERR_TUNNEL_CONNECTION_FAILED at https://bot.sannysoft.com/',
          ),
        ],
        probe: loaded({ published: JSON.stringify(report()) }),
      },
    );
    expect(calls.map((call) => call.id)).toEqual(['sanny', 'sanny', 'probe']);
    expect(pauses).toEqual([SELFTEST_RETRY_PAUSE_MS]);
    expect(response.pages.map((page) => [page.id, page.status, page.attempts])).toEqual([
      ['sanny', 'unreachable', 2],
      ['probe', 'ok', 1],
    ]);
    // The finding names the failure that decided: the second one.
    expect(response.findings[0]).toMatchObject({
      page: 'sanny',
      check: 'page',
      status: 'unknown',
      observed: 'page.goto: net::ERR_TUNNEL_CONNECTION_FAILED at https://bot.sannysoft.com/',
    });
    // Unreachable as before: no verdict on it, the run incomplete, nothing failed.
    expect(response).toMatchObject({ passed: true, complete: false });
  });

  it('loads a page again only after a navigation failure worth it, never a page that arrived', async () => {
    const { response, calls, pauses } = await run(
      [
        // Arrived and shows an automation flag: judged, not loaded again.
        { id: 'red', url: 'https://bot.sannysoft.com/', kind: 'sannysoft' },
        // Arrived and could not be read: unreachable at once.
        { id: 'unread', url: 'https://a.example.org/', kind: 'generic' },
        // Turned into a download: the same would happen again.
        { id: 'download', url: 'https://b.example.org/file', kind: 'generic' },
        // Did not arrive for the network: loaded once more.
        { id: 'net', url: 'https://c.example.org/', kind: 'generic' },
      ],
      {
        red: loaded({
          rows: [{ cells: ['WebDriver (New)', 'present (failed)'], classes: ['', 'failed'] }],
        }),
        unread: new Error('the screenshot could not be taken'),
        download: didNotArrive('aborted', 'page.goto: Download is starting'),
        net: [didNotArrive('navigation_failed', 'page.goto: net::ERR_CONNECTION_RESET'), loaded()],
      },
    );
    expect(calls.map((call) => call.id)).toEqual(['red', 'unread', 'download', 'net', 'net']);
    expect(pauses).toEqual([SELFTEST_RETRY_PAUSE_MS]);
    expect(response.pages.map((page) => [page.id, page.status, page.attempts])).toEqual([
      ['red', 'ok', 1],
      ['unread', 'unreachable', 1],
      ['download', 'unreachable', 1],
      ['net', 'ok', 2],
    ]);
    expect(response.findings.filter((finding) => finding.status === 'unknown')).toEqual([
      expect.objectContaining({ page: 'unread', observed: 'the screenshot could not be taken' }),
      expect.objectContaining({ page: 'download', observed: 'page.goto: Download is starting' }),
    ]);
    // The red row of the page that arrived fails the run as it always did.
    expect(response).toMatchObject({ passed: false, complete: false });
    // The error class itself: the contract's code, the message, the cause.
    const failure = didNotArrive('timeout', 'page.goto: Timeout 45000ms exceeded.');
    expect(failure).toBeInstanceOf(Error);
    expect(failure).toMatchObject({
      name: 'NavigationFailed',
      code: 'timeout',
      message: 'page.goto: Timeout 45000ms exceeded.',
      retried: true,
    });
    expect(failure.cause).toBeInstanceOf(Error);
    expect(didNotArrive('aborted', 'closed').retried).toBe(false);
  });

  it('reports a thrown value that is not an error', async () => {
    const root = await mkdtemp(path.join(tmpdir(), 'kage-selftest-'));
    const response = await runSelftest(
      // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors -- a driver may reject with anything
      { load: () => Promise.reject('plain string') },
      { pages: [{ id: 'x', url: 'https://x.example.org/', kind: 'generic' }], expected },
      {
        artifacts: new ArtifactWriter(root),
        artifactPrefix: 'p',
        defaultPages: [],
        now: () => new Date(0),
        sleep: () => Promise.resolve(),
      },
    );
    expect(response.findings[0]?.observed).toBe('plain string');
  });

  it('is incomplete without any page', async () => {
    const root = await mkdtemp(path.join(tmpdir(), 'kage-selftest-'));
    const response = await runSelftest(
      { load: () => Promise.reject(new Error('unused')) },
      { expected },
      {
        artifacts: new ArtifactWriter(root),
        artifactPrefix: 'p',
        defaultPages: [],
        now: () => new Date(0),
        sleep: () => Promise.resolve(),
      },
    );
    expect(response).toMatchObject({
      passed: false,
      complete: false,
      score: 100,
      findings: [],
      pages: [],
    });
  });
});
