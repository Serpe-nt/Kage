import type { GlMode, OpenContextRequest } from '@kage/contract';
import {
  EngineError,
  formatCpuList,
  keyboardLayoutOf,
  personaCpus,
  type FingerprintDocument,
  type WorkArea,
} from '@kage/engine-core';

export { personaCpus } from '@kage/engine-core';

/**
 * Everything a persona context is launched with, as plain data.
 *
 * The plan is a pure function of the persisted fingerprint, the open
 * request and the host's CPUs (spec §6.1 step 3: the same document is
 * applied the same way on every open). It holds launch parameters only:
 * nothing else makes the persona, so what a page reads is true in the
 * window, in every frame and in every worker (ADR 0009).
 */
export interface LaunchPlan {
  /** The persona's own X display: its screen in physical pixels. */
  readonly display: { readonly width: number; readonly height: number; readonly depth: number };
  /** What the desktop's top bar leaves free of the screen; announced on the display. */
  readonly workArea: WorkArea;
  /** The keyboard layout of the display: the one people of the persona's locale type on. */
  readonly layout: string;
  /** The browser window: the whole work area, as a maximized window has it. */
  readonly window: {
    readonly x: number;
    readonly y: number;
    readonly width: number;
    readonly height: number;
  };
  /** Environment of the browser process, besides the display. */
  readonly env: Readonly<Record<string, string>>;
  /**
   * Kage's switches on top of the driver's it keeps ({@link KAGE_SWITCHES},
   * {@link DRIVER_SWITCHES_KEPT}) and the persona's own; the driver adds its
   * pipe, the profile, the start page and the proxy.
   */
  readonly args: readonly string[];
  /** CPUs the browser may run on; their count is `navigator.hardwareConcurrency`. */
  readonly cpus: readonly number[];
  /** Keys written into the profile's `Preferences` before launch. */
  readonly preferences: ProfilePreferences;
  /** The proxy with a bypass list that sends loopback through it too. */
  readonly proxy: {
    readonly server: string;
    readonly username: string;
    readonly password: string;
    readonly bypass: string;
  };
  /** The point the geolocation API reports once a site has permission. */
  readonly geolocation: {
    readonly latitude: number;
    readonly longitude: number;
    readonly accuracy: number;
  } | null;
  readonly gl: GlMode;
}

/** The keys of a Chrome profile's `Preferences` that Kage owns. */
export interface ProfilePreferences {
  readonly intl: { readonly accept_languages: string; readonly selected_languages: string };
  readonly webrtc: { readonly ip_handling_policy: string };
  readonly autofill: {
    /**
     * Off: Chrome neither keeps what is typed into a form nor offers it.
     * Its list of earlier entries opens over the field below, took the click
     * meant for that one and filled in what an earlier caller had typed
     * (F512). A person has the same switch in Chrome's settings, under the
     * addresses, and no page can read it. The switch of the payment cards is
     * left as Chrome has it.
     */
    readonly profile_enabled: boolean;
  };
  /**
   * Off: Chrome does not ask whether to save a password. It asks once a form
   * with one was sent, in a bubble over the top right of the next page that
   * takes the clicks and keys there (F635). A person has the same switch in
   * Chrome's password settings, and no page can read it.
   */
  readonly credentials_enable_service: boolean;
  readonly download_bubble: {
    /**
     * Off: a finished download shows at its icon alone, not in a bubble over
     * the top right of the page, which takes the clicks and keys there for
     * seconds (F635). A person has the same switch in Chrome's download
     * settings, and no page can read it.
     */
    readonly partial_view_enabled: boolean;
  };
  readonly translate: {
    /**
     * Off: Chrome does not offer to translate a page. The bubble it does that
     * in opens by itself over the top right of a page in another language than
     * the persona's, stays there and takes every click and key meant for what
     * is under it (F585). A person has the same switch in Chrome's settings,
     * under the languages, and no page can read it.
     */
    readonly enabled: boolean;
  };
  readonly browser: {
    /**
     * Where Chrome opens its window, as it writes it down itself when it
     * ends, in CSS pixels. Not by `--window-position` and `--window-size`:
     * Chrome gives those to every window it opens, so a page's popup was as
     * large as the browser and could not be moved (F506).
     */
    readonly window_placement: {
      readonly left: number;
      readonly top: number;
      readonly right: number;
      readonly bottom: number;
      readonly maximized: boolean;
      readonly work_area_left: number;
      readonly work_area_top: number;
      readonly work_area_right: number;
      readonly work_area_bottom: number;
    };
  };
}

/**
 * Height in pixels of the bar a desktop keeps at the top of the screen
 * (GNOME's, on the distribution the image is built on). A browser on a
 * bare X server reports a work area as large as the screen, which no
 * desktop with a panel does; the display announces this bar and the
 * window is placed below it, so `screen.availHeight` and `screen.availTop`
 * are a desktop's.
 */
export const PANEL_HEIGHT = 32;

/**
 * Chromium's rule that sends loopback through the proxy as well. Without it
 * a page that asks for `localhost` would reach the sidecar's own network
 * instead of leaving through the proxy (spec §19).
 */
export const LOOPBACK_THROUGH_PROXY = '<-loopback>';

/**
 * WebRTC must not send UDP around the proxy: a STUN request from the host
 * tells a page the host's real address. With this policy nothing leaves
 * outside the proxy; the price is that no ICE candidate is gathered at all.
 */
export const WEBRTC_POLICY = 'disable_non_proxied_udp';

/**
 * The driver's default switches that Kage leaves out, spelled as
 * patchright 1.63.0 spells them (`chromiumSwitches` in patchright-core's
 * `lib/coreBundle.js`), for its `ignoreDefaultArgs` (ADR 0014). Each is
 * left to Chrome's own default, as in a Chrome nobody configured; the
 * Chrome switch audit measured what each changes. The driver drops an
 * argument only where it is spelled exactly so, and from Kage's own
 * arguments too: none of these may be one of them.
 */
export const DRIVER_SWITCHES_LEFT_OUT: readonly string[] = [
  // No effect on Google Chrome, which applies its built-in variations seed either way.
  '--disable-field-trial-config',
  // A tab behind another has its timers throttled again, as Chrome's are;
  // a persona's page is in front, and Linux tracks no occlusion.
  '--disable-background-timer-throttling',
  '--disable-backgrounding-occluded-windows',
  '--disable-renderer-backgrounding',
  // Every feature back on, among them ThirdPartyStoragePartitioning (a
  // cross-site frame read its site's first-party storage), HttpsUpgrades
  // (an `http` address of a public host is tried over https first and
  // falls back by itself) and PaintHolding; the three Kage keeps off are
  // in {@link KAGE_SWITCHES}.
  '--disable-features=AvoidUnnecessaryBeforeUnloadCheckSync,DestroyProfileOnBrowserClose,DialMediaRouteProvider,GlobalMediaControls,HttpsUpgrades,LensOverlay,MediaRouter,PaintHolding,ThirdPartyStoragePartitioning,BlockOriginHeaderModificationOnRedirect,Translate,AutoDeElevate,OptimizationHints,msForceBrowserSignIn,msEdgeUpdateLaunchServicesPreferredVersion',
  // Nothing to change on Xvfb, which has no display profile.
  '--force-color-profile=srgb',
  // No account is signed in.
  '--disable-sync',
  // For Edge, macOS, Windows or Chrome for Testing: nothing in this Chrome.
  '--disable-edgeupdater',
  '--disable-updater-scheduler',
  '--use-mock-keychain',
  '--no-service-autorun',
  '--edge-skip-compat-layer-relaunch',
  '--disable-infobars',
];

/**
 * The driver's default switches that Kage keeps, each for a reason no page
 * can see or one Kage cannot do without (ADR 0014; the known tells in
 * `docs/runbooks/engine-chromium.md`).
 */
export const DRIVER_SWITCHES_KEPT: readonly string[] = [
  // The driver: a new profile's first-run window holds the start page,
  // and the launch times out without it.
  '--no-first-run',
  // A bar over the page on every start of a Chrome that is not the
  // system's default browser; a person who made it the default never sees one.
  '--no-default-browser-check',
  // Modal dialogs over the page (the search engine choice in the EEA, a
  // page that does not answer, a reload of a POST) would take the hand's
  // clicks; no page sees them.
  '--disable-search-engine-choice-screen',
  '--disable-hang-monitor',
  '--disable-prompt-on-repost',
  // No crash dump with a page's memory and the persona's proxy credential
  // on the personas volume; a Chrome without its user's consent sends none.
  '--disable-breakpad',
  // A container's /dev/shm may be 64 MB; Chrome then uses /tmp.
  '--disable-dev-shm-usage',
  // The profile's secrets in the profile, never in the keyring of a
  // developer's desktop; the image has no keyring and gets the same store.
  '--password-store=basic',
  // The PDF and screenshot captures as they are measured (the screenshot
  // path is the one hardened for slow hosts).
  '--export-tagged-pdf',
  '--enable-features=CDPScreenshotNewSurface',
  // Google's background services stay quiet: no variations seed, no
  // component downloads, no network-time query through the persona's
  // proxy. A known tell for Google's own properties, which see no
  // `X-Client-Data` from a persona.
  '--disable-background-networking',
  // The driver's pipe turns Chrome's automation flag on, and with it
  // `navigator.webdriver`; this switch turns it off again.
  '--disable-blink-features=AutomationControlled',
];

/** The switches Kage adds to the ones it keeps of the driver's (ADR 0014). */
export const KAGE_SWITCHES: readonly string[] = [
  // Without it Chrome shows a bar about the AutomationControlled switch
  // ("an unsupported command-line flag") over every page, 56 px of the
  // viewport; it suppresses Chrome's startup bars and changed nothing a
  // page reads (measured with the reference page, CreepJS and the active
  // field trials).
  '--test-type',
  // Without it Chrome asks over the page's top right whether to restore its
  // pages, at every start after one that did not end by itself, and takes the
  // clicks there (F580). Chrome also counts such a start as any other then: a
  // minute later it drops the session cookies nobody used for seven days.
  '--hide-crash-restore-bubble',
  // Off on purpose, each a known tell: the built-in AI APIs answer
  // `unavailable` instead of downloading models through the proxy, and a
  // page cannot start Cast discovery (multicast) on the sidecar's network.
  '--disable-features=MediaRouter,DialMediaRouteProvider,OptimizationHints',
];

/**
 * Every switch of Chrome but the driver's connection (its pipe, the
 * profile, the start page, the proxy) and the persona's own language and GL
 * switches: the list ADR 0014 names. Anything else is Chrome's own
 * default.
 */
export const CHROME_SWITCHES: readonly string[] = [...DRIVER_SWITCHES_KEPT, ...KAGE_SWITCHES];

const GL_ARGS: Readonly<Record<GlMode, readonly string[]>> = {
  none: [],
  swiftshader: ['--enable-unsafe-swiftshader'],
  // Mesa's software renderer through ANGLE: a renderer string real Linux
  // machines without GPU acceleration report, the same in window and worker.
  // A known tell: a Chrome nobody configured refuses llvmpipe by its
  // blocklist and has no WebGL at all on such a machine (measured); the
  // host's GPU (`host`) is the answer.
  llvmpipe: ['--use-gl=angle', '--use-angle=gl', '--ignore-gpu-blocklist'],
  // A GPU of the host mapped into the container (/dev/dri): Chrome's defaults.
  host: [],
};

/** What the plan needs to know about the host. */
export interface PlanHost {
  /** Ids of the CPUs the sidecar may run on. */
  readonly cpus: readonly number[];
  readonly gl: GlMode;
}

/**
 * Builds the launch plan of a context.
 *
 * @throws {EngineError} `invalid_request` when the request's screen is not
 *   the fingerprint's: a persona's screen never changes.
 */
export function launchPlan(
  document: FingerprintDocument,
  request: OpenContextRequest,
  host: PlanHost,
): LaunchPlan {
  const { screen } = document.native;
  const asked = request.screen;
  if (
    asked.width !== screen.width ||
    asked.height !== screen.height ||
    asked.dpr !== screen.dpr ||
    asked.color_depth !== screen.color_depth
  ) {
    throw new EngineError(
      'invalid_request',
      `screen ${asked.width}x${asked.height}@${asked.dpr}/${asked.color_depth} is not the fingerprint's ${screen.width}x${screen.height}@${screen.dpr}/${screen.color_depth}`,
    );
  }
  if (host.cpus.length === 0) {
    throw new EngineError('internal', 'the host reports no usable CPU');
  }
  const physical = {
    width: Math.round(screen.width * screen.dpr),
    height: Math.round(screen.height * screen.dpr),
  };
  const languages = request.languages.join(',');
  const locale = request.locale;
  const posixLocale = locale.replace('-', '_');
  const window = {
    x: 0,
    y: PANEL_HEIGHT,
    width: screen.width,
    height: screen.height - PANEL_HEIGHT,
  };
  const edges = {
    left: window.x,
    top: window.y,
    right: window.x + window.width,
    bottom: window.y + window.height,
  };
  const args = [
    ...KAGE_SWITCHES,
    `--lang=${locale}`,
    ...(screen.dpr === 1 ? [] : [`--force-device-scale-factor=${screen.dpr}`]),
    ...GL_ARGS[host.gl],
  ];
  return {
    // 24 bits is what an X display has; the generator's Linux fingerprints say the same.
    display: { ...physical, depth: 24 },
    workArea: {
      x: 0,
      y: Math.round(PANEL_HEIGHT * screen.dpr),
      width: physical.width,
      height: physical.height - Math.round(PANEL_HEIGHT * screen.dpr),
    },
    // Chrome's key events are those of Linux, the system it runs on and claims (ADR 0009).
    layout: keyboardLayoutOf(locale, 'linux'),
    window,
    env: {
      TZ: request.timezone,
      LANG: `${posixLocale}.UTF-8`,
      LANGUAGE: posixLocale,
    },
    args,
    cpus: personaCpus(document.seed, document.native.hardware_concurrency, host.cpus),
    preferences: {
      intl: { accept_languages: languages, selected_languages: languages },
      webrtc: { ip_handling_policy: WEBRTC_POLICY },
      autofill: { profile_enabled: false },
      credentials_enable_service: false,
      download_bubble: { partial_view_enabled: false },
      translate: { enabled: false },
      browser: {
        window_placement: {
          ...edges,
          maximized: false,
          work_area_left: edges.left,
          work_area_top: edges.top,
          work_area_right: edges.right,
          work_area_bottom: edges.bottom,
        },
      },
    },
    proxy: {
      server: request.proxy.server,
      username: request.proxy.username,
      password: request.proxy.password,
      bypass: LOOPBACK_THROUGH_PROXY,
    },
    geolocation:
      request.geolocation === null
        ? null
        : {
            latitude: request.geolocation.latitude,
            longitude: request.geolocation.longitude,
            accuracy: request.geolocation.accuracy_m,
          },
    gl: host.gl,
  };
}

/** The value of `KAGE_CPU_LIST` for a plan. */
export function cpuListOf(plan: LaunchPlan): string {
  return formatCpuList(plan.cpus);
}
