import type { ClaimedOs, OpenContextRequest, PaperFormat } from '@kage/contract';
import {
  EngineError,
  formatCpuList,
  keyboardLayoutOf,
  personaCpus,
  type FingerprintDocument,
} from '@kage/engine-core';

import { generatedOf, validateConfig, type CamoufoxConfig } from './fingerprint.js';
import { personaFontconfig } from './fontconfig.js';
import type { HostFacts } from './host.js';

/** Longest value of one `CAMOU_CONFIG_<n>` or `CAMOU_PREFS_<n>` variable, as the browser reads them. */
const CONFIG_CHUNK = 32_767;

/**
 * Everything a Firefox persona context is launched with, as plain data.
 *
 * Like the Chromium engine's plan it is a pure function of the persisted
 * fingerprint, the open request and the host (spec §6.1 step 3): opening a
 * context generates nothing and asks nobody, so the same document gives the
 * same browser every time. The launcher's own `launchOptions` is not used
 * (ADR 0008, `docs/runbooks/engine-firefox.md`).
 */
export interface LaunchPlan {
  /** The persona's own X display: its screen, which a page reads the size of. */
  readonly display: { readonly width: number; readonly height: number; readonly depth: number };
  /** The height of the claimed system's menu bar, below which the display keeps the windows. */
  readonly menuBar: number;
  /** The keyboard layout of the display: the one people of the persona's locale type on. */
  readonly layout: string;
  /** The browser's configuration as it is sent: what the build reads of the document, and the request's. */
  readonly config: CamoufoxConfig;
  /**
   * The browser's environment from the plan: the configuration as
   * `CAMOU_CONFIG_1`, `CAMOU_CONFIG_2`, …, and the preferences as
   * `CAMOU_PREFS_1`, …, which the build applies while it starts.
   */
  readonly configEnv: Readonly<Record<string, string>>;
  /** The fontconfig file of the claimed system, written into the persona's home before launch. */
  readonly fontconfig: string;
  /**
   * Firefox preferences of the launch. The build applies them while it
   * starts (through `CAMOU_PREFS`), and the driver sets them again once it
   * is connected: a preference Gecko reads during startup, the language of
   * the browser's own messages above all, would otherwise come too late.
   */
  readonly preferences: Readonly<Record<string, string | number | boolean>>;
  /** The paper the browser prints on. */
  readonly paper: PaperFormat;
  /** CPUs the browser may run on. */
  readonly cpus: readonly number[];
  readonly proxy: {
    readonly server: string;
    readonly username: string;
    readonly password: string;
  };
}

/**
 * Configuration keys the engine never sends, whatever a document holds.
 *
 * `navigator.doNotTrack` and `navigator.globalPrivacyControl` are Firefox
 * preferences, and a page reads them twice: in a script, and in the `DNT`
 * and `Sec-GPC` headers of every request. The real-device records of the
 * generator say `"1"` and `true` for most personas (all of 400 drawn, and
 * two in three Windows and nine in ten macOS ones), where a Firefox nobody
 * configured says `unspecified` and `false`. Camoufox 152 ignored both
 * keys; 156 applies the second to the script value alone, so that a page
 * read `true` with no header (measured). Without the keys the persona is
 * Firefox's default in both places.
 */
export const NEVER_APPLIED: readonly string[] = [
  'navigator.doNotTrack',
  'navigator.globalPrivacyControl',
];

/**
 * The screen's size, which the engine does not send either: the browser
 * reads the persona's display, which is as large. The build gives a
 * printer the size these keys name, too, and a PDF had pages as large as
 * the screen, on which no paper preference has any effect (F340).
 */
const FROM_THE_DISPLAY: readonly string[] = ['screen.width', 'screen.height'];

/**
 * The countries whose paper is US Letter: Unicode CLDR, `paperSize
 * type="US-Letter"` of `supplementalData.xml`, the list GTK has as well.
 */
const LETTER_COUNTRIES: ReadonlySet<string> = new Set([
  'BZ',
  'CA',
  'CL',
  'CO',
  'CR',
  'GT',
  'MX',
  'NI',
  'PA',
  'PH',
  'PR',
  'SV',
  'US',
  'VE',
]);

/**
 * The paper a new Firefox prints on with "Save to PDF" (F340). On Windows
 * and macOS it is US Letter for everybody, whatever the country (the
 * defaults of Firefox's `nsPrintSettings`). On Linux GTK says it, by the
 * country of the system's locale, which is the persona's.
 *
 * @param region the region of the persona's locale.
 */
export function paperOf(os: ClaimedOs, region: string): PaperFormat {
  return os !== 'linux' || LETTER_COUNTRIES.has(region) ? 'letter' : 'a4';
}

/** Each paper as Firefox keeps it for a printer: its name, its unit (0 inches, 1 millimeters) and its size. */
const PAPERS: Readonly<Record<PaperFormat, readonly [string, number, string, string]>> = {
  a4: ['iso_a4', 1, '210', '297'],
  letter: ['na_letter', 0, '8.5', '11'],
};

/** The printer every print goes to: into a file, without a dialog. */
const PRINTER = 'print.printer_Mozilla_Save_to_PDF';

/** The preferences that have the browser print on that paper, upright. */
export function paperPreferences(paper: PaperFormat): Record<string, string | number> {
  const [id, unit, width, height] = PAPERS[paper];
  return {
    [`${PRINTER}.print_paper_id`]: id,
    [`${PRINTER}.print_paper_size_unit`]: unit,
    [`${PRINTER}.print_paper_width`]: width,
    [`${PRINTER}.print_paper_height`]: height,
    [`${PRINTER}.print_orientation`]: 0,
  };
}

/** `ui.key.accelKey` of a Firefox on a Mac: the key code of Command (its `StaticPrefList.yaml` at 156.0.1). */
const MAC_SHORTCUT_KEY = 224;

/**
 * Preferences every persona runs with.
 *
 * - Loopback is sent through the proxy like any other host: a page that
 *   asks for `localhost` must not reach the sidecar's own network (§19).
 * - WebRTC gathers nothing that would leave around the proxy; the build's
 *   default says the same and is repeated here so that a build that
 *   changes it fails a test instead of leaking.
 * - Printing goes to a file without a dialog: that is how a PDF is made,
 *   by the keyboard shortcut a person would use.
 * - Sound waits for the user, as in a Firefox nobody configured
 *   (`media.autoplay.default` 1). The 156 build ships that default itself;
 *   the 152 build allowed every page to play at once, which a page read
 *   with `navigator.getAutoplayPolicy()` (M5.1). The line stays as a guard
 *   against a build that changes it again.
 * - The memory cache and compression dictionaries are Firefox's defaults.
 *   The build turns both off (`browser.cache.memory.enable` in its
 *   `camoufox.cfg`, `network.http.dictionaries.enable` in its compiled
 *   defaults), so that a page would time repeated loads from disk and a
 *   site that offers a dictionary would never be told one is available,
 *   where a stock Firefox 156 does both (the audit of the 156 milestone).
 * - Focus is the window's own, as on a desktop (`focusmanager.testmode`
 *   off; the build turns it on, as Playwright does, so that a window
 *   without the keyboard focus behaves as if it had it). With it on,
 *   Firefox never gives its input method the focus, and a dead key and
 *   the letter after it arrived apart (`´`, `e` as `e`): Camoufox
 *   personas typed such letters on lent keys, which no keyboard has (the
 *   review of #115). The engine gives every window the display's keyboard
 *   focus as it is shown, as a window manager does.
 * - Firefox's bar that offers to open the tabs of the session before
 *   (`browser.startup.couldRestoreSession.count`) is never shown. Firefox
 *   shows it once, on the second start of a profile that has a session to
 *   restore, above the page: the persona's page was 50 pixels lower on
 *   that start than on every other (F279). With the count at -1, as
 *   Firefox's own remote agent sets it, the window's page area is a stock
 *   Firefox's at that window size on every start.
 */
export function basePreferences(pdfPath: string): Record<string, string | number | boolean> {
  return {
    'webgl.force-enabled': true,
    'focusmanager.testmode': false,
    'browser.startup.couldRestoreSession.count': -1,
    'network.proxy.allow_hijacking_localhost': true,
    'network.proxy.no_proxies_on': '',
    'media.peerconnection.ice.proxy_only_if_behind_proxy': true,
    'media.peerconnection.ice.default_address_only': true,
    'network.http.http3.enable': false,
    'media.autoplay.default': 1,
    'browser.cache.memory.enable': true,
    'network.http.dictionaries.enable': true,
    'print.always_print_silent': true,
    print_printer: 'Mozilla Save to PDF',
    [`${PRINTER}.print_to_file`]: true,
    [`${PRINTER}.print_to_filename`]: pdfPath,
    [`${PRINTER}.print_bgcolor`]: true,
    [`${PRINTER}.print_bgimages`]: true,
  };
}

/**
 * The language of the browser's own interface (its messages, form
 * validation, error pages) by the persona's locale: the Firefox build a
 * person there installs. Keys are a locale tag or a language; the tag is
 * tried first. Covers every locale the persona tables give
 * (`kage_core::persona::locale`, D34).
 */
const FIREFOX_UI_LOCALES: Readonly<Record<string, string>> = {
  de: 'de',
  fr: 'fr',
  it: 'it',
  nl: 'nl',
  pl: 'pl',
  ro: 'ro',
  sv: 'sv-SE',
  pt: 'pt-PT',
  'pt-BR': 'pt-BR',
  es: 'es-ES',
  'es-AR': 'es-AR',
  'es-CL': 'es-CL',
  'es-MX': 'es-MX',
  en: 'en-US',
  'en-GB': 'en-GB',
  // Ireland has no Firefox of its own in English; people there use the British one.
  'en-IE': 'en-GB',
  'en-CA': 'en-CA',
};

/**
 * The interface language of a persona's Firefox (`intl.locale.requested`),
 * one the build ships, else `en-US`.
 *
 * Measured on Mozilla's own 156.0.1 builds: with the system's locale of the
 * country, the German build reports `de-DE` to `Intl` and German messages,
 * the French `fr-FR`, the Italian `it-IT`, the British `en-GB`. Camoufox's
 * locale keys give `Intl` the persona's own tag; this gives it the
 * messages. Camoufox 152 shipped `en-US` alone, so every persona's form
 * messages were English.
 */
export function firefoxUiLocale(locale: string, available: readonly string[]): string {
  const [language = '', ...rest] = locale.split('-');
  const region = rest.find((part) => /^([A-Za-z]{2}|\d{3})$/.test(part));
  const tag = region === undefined ? language : `${language.toLowerCase()}-${region.toUpperCase()}`;
  const wanted = FIREFOX_UI_LOCALES[tag] ?? FIREFOX_UI_LOCALES[language.toLowerCase()];
  return wanted !== undefined && available.includes(wanted) ? wanted : 'en-US';
}

/** Whether a configuration names an Apple graphics processor. */
const APPLE_GPU = /\bApple\b/;

/**
 * WebGPU as Firefox 156 has it on the claimed device.
 *
 * Firefox enables WebGPU on Windows and on Macs with Apple's graphics
 * processors, and not on Linux or an Intel Mac (`dom.webgpu.enabled`), so
 * a persona claiming Windows without `navigator.gpu` was one more thing a
 * page could read. The persona's device is not the host's, so its adapter
 * is blocked (`gfx.blacklist.webgpu` 4, a device Firefox refuses):
 * `requestAdapter()` answers `null`, as on a machine whose graphics driver
 * Firefox does not trust (measured: present, `null`, nothing else changes).
 */
export function webgpuPreferences(
  os: ClaimedOs,
  config: CamoufoxConfig,
): Record<string, string | number | boolean> {
  const text = (key: string) => {
    const value = config[key];
    return typeof value === 'string' ? value : '';
  };
  const gpu = `${text('webGl:vendor')} ${text('webGl:renderer')}`;
  if (os === 'windows' || (os === 'macos' && APPLE_GPU.test(gpu))) {
    return { 'dom.webgpu.enabled': true, 'gfx.blacklist.webgpu': 4 };
  }
  return {};
}

/** What a maximized window on Windows is wider and higher than what it covers: 8 pixels on every side. */
const MAXIMIZED_FRAME = 16;

/**
 * What the claimed system keeps free of a screen's height, as a page reads
 * it (`screen.height - screen.availHeight`): a fixed taskbar of the
 * system's, from Firefox's baseline fingerprinting protection
 * (`nsRFPService::GetSpoofedScreenAvailSize`), which the build gives of the
 * claimed system. The suites with the real browser hold these to what it answers.
 */
export const TASKBAR_HEIGHT: Readonly<Record<ClaimedOs, number>> = {
  windows: 48,
  macos: 76,
  linux: 0,
};

/**
 * The height of the menu bar at the top of the claimed system's screen, as a
 * page reads it (`screen.availTop`); from the same place as
 * {@link TASKBAR_HEIGHT}, of which it is a part on macOS. The persona's
 * display keeps every window below it.
 */
export const MENU_BAR_HEIGHT: Readonly<Record<ClaimedOs, number>> = {
  windows: 0,
  macos: 25,
  linux: 0,
};

/**
 * Tells the pinned build's driver how high the menu bar is (ADR 0021): it
 * moves a window that opens higher below it before the page that opened the
 * window can read where it is. The display keeps every window there all the
 * same. No page reads a preference.
 */
export const MENU_BAR_PREFERENCE = 'kage.menu_bar';

/** The keys of a window's place. */
const WINDOW_PLACE: readonly string[] = ['window.screenX', 'window.screenY'];

/**
 * The persona's window as the build can show it: no larger than the screen
 * below its menu bar (F298, F302), and above its taskbar where it would
 * cover all of that.
 *
 * The recorded devices have their windows anywhere, on a second monitor
 * too, and maximized ones a few pixels larger than what they cover. The
 * pinned build cannot show either without contradicting itself. The place is
 * left out: the browser's own window begins at the left edge, below the menu
 * bar, where the display has it ({@link MENU_BAR_HEIGHT}). A window
 * wider than its screen gets the screen's width and loses as much in
 * height, at most a maximized window's border. One that is higher all the
 * same gets the height below the menu bar: none of Kage's screen classes has
 * one, and a page would read the display that shows it as its screen (F340).
 *
 * A window that covers all of that then ends where the taskbar begins, as a
 * maximized one does ({@link TASKBAR_HEIGHT}). Any other keeps its size, also
 * one that ends a few pixels below that line.
 *
 * It holds for every persona from its next start on. The document keeps
 * what was recorded, for a build that shows a window where it is told to.
 */
export function shownWindow(os: ClaimedOs, config: CamoufoxConfig): CamoufoxConfig {
  const shown: CamoufoxConfig = Object.fromEntries(
    Object.entries(config).filter(([key]) => !WINDOW_PLACE.includes(key)),
  );
  const width = config['window.outerWidth'];
  let height = config['window.outerHeight'];
  const screenWidth = config['screen.width'];
  const screenHeight = config['screen.height'];
  const most =
    typeof screenHeight === 'number'
      ? screenHeight - MENU_BAR_HEIGHT[os]
      : Number.POSITIVE_INFINITY;
  if (typeof width === 'number' && typeof screenWidth === 'number' && width > screenWidth) {
    shown['window.outerWidth'] = screenWidth;
    if (typeof height === 'number') {
      height -= Math.min(width - screenWidth, MAXIMIZED_FRAME);
      shown['window.outerHeight'] = height;
    }
  }
  if (typeof height === 'number' && height > most) {
    shown['window.outerHeight'] = most;
  }
  if (
    typeof screenHeight === 'number' &&
    shown['window.outerWidth'] === screenWidth &&
    shown['window.outerHeight'] === most
  ) {
    shown['window.outerHeight'] = screenHeight - TASKBAR_HEIGHT[os];
  }
  return shown;
}

/** The touch points a Windows touch screen reports to Firefox. */
const TOUCH_SCREEN_POINTS = 10;

/**
 * The touch screen of a Windows persona as a Windows machine has one: none
 * or ten points (F62).
 *
 * `camoufox-js` draws 1 or 2 points for some Windows devices. Firefox 156
 * shows a page 0, 1 or 5 (`nsRFPService::CollapseMaxTouchPoints`, on by
 * default, and the build passes the configured count through it), so ten
 * read as 5 and a drawn 1 no longer as 1. By Mozilla's source, not measured
 * on a real Windows Firefox.
 *
 * Like {@link shownWindow} it holds from a persona's next start on, and the
 * document keeps what was drawn.
 */
export function shownTouch(os: ClaimedOs, config: CamoufoxConfig): CamoufoxConfig {
  const points = config['navigator.maxTouchPoints'];
  return os === 'windows' && typeof points === 'number' && points > 0
    ? { ...config, 'navigator.maxTouchPoints': TOUCH_SCREEN_POINTS }
    : config;
}

/** Splits a text into the chunks of one variable family (`<prefix>1`, `<prefix>2`, …). */
function chunked(prefix: string, text: string): Record<string, string> {
  const env: Record<string, string> = {};
  for (let offset = 0; offset < text.length; offset += CONFIG_CHUNK) {
    env[`${prefix}${Math.floor(offset / CONFIG_CHUNK) + 1}`] = text.slice(
      offset,
      offset + CONFIG_CHUNK,
    );
  }
  return env;
}

/** Splits a configuration into the environment variables the browser reads it from. */
export function configEnvironment(config: CamoufoxConfig): Record<string, string> {
  return chunked('CAMOU_CONFIG_', JSON.stringify(config));
}

/**
 * The preferences as the build's `camoufox.cfg` reads them while the
 * browser starts (`CAMOU_PREFS_<n>`, JSON): it writes each to the default
 * branch before anything reads it.
 */
export function preferenceEnvironment(
  preferences: Readonly<Record<string, string | number | boolean>>,
): Record<string, string> {
  return Object.keys(preferences).length === 0
    ? {}
    : chunked('CAMOU_PREFS_', JSON.stringify(preferences));
}

/**
 * The keys an open request adds to the persisted configuration: language,
 * time zone and position always come from Kage, never from a lookup of the
 * proxy's address (the launcher's `geoip` is not used).
 *
 * @throws {EngineError} `invalid_request` when the locale has no region.
 */
export function localeConfig(request: OpenContextRequest): CamoufoxConfig {
  const [language, ...rest] = request.locale.split('-');
  const region = rest.find((part) => /^([A-Za-z]{2}|\d{3})$/.test(part));
  const script = rest.find((part) => /^[A-Za-z]{4}$/.test(part));
  if (language === undefined || region === undefined) {
    throw new EngineError(
      'invalid_request',
      `the firefox engine needs a locale with a region, for example de-DE; got ${request.locale}`,
    );
  }
  const config: CamoufoxConfig = {
    'locale:language': language.toLowerCase(),
    'locale:region': region.toUpperCase(),
    'locale:all': request.languages.join(', '),
    timezone: request.timezone,
  };
  if (script !== undefined) {
    config['locale:script'] = script;
  }
  if (request.geolocation !== null) {
    config['geolocation:latitude'] = request.geolocation.latitude;
    config['geolocation:longitude'] = request.geolocation.longitude;
    config['geolocation:accuracy'] = request.geolocation.accuracy_m;
  }
  return config;
}

/**
 * Builds the launch plan of a context.
 *
 * What the browser is sent of the document is what the build reads: a key
 * the build declares `removed` (the canvas and glyph-spacing seeds,
 * `disableTheming` and others, which Camoufox 156 dropped) has no effect
 * and is left out, and so are the keys of {@link NEVER_APPLIED} and the
 * screen's size, which the display has ({@link FROM_THE_DISPLAY}). The
 * window goes where the build can show it ({@link shownWindow}), and a touch
 * screen `camoufox-js` drew is a Windows one ({@link shownTouch}). The
 * document itself keeps all of it as it was generated.
 *
 * @param pdfPath where the browser writes a printed page.
 * @throws {EngineError} `invalid_request` when the request's screen is not
 *   the fingerprint's: a persona's screen never changes.
 */
export function launchPlan(
  document: FingerprintDocument,
  request: OpenContextRequest,
  host: Pick<
    HostFacts,
    'installDir' | 'properties' | 'removedProperties' | 'locales' | 'fontconfig' | 'cpus'
  >,
  pdfPath: string,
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
  const generated = generatedOf(document);
  const placed = shownWindow(document.claimed_os, generated.config);
  // The second generator writes the count Firefox 156 shows (ADR 0019); only
  // its documents say which draw they are.
  const shown = generated.draw === undefined ? shownTouch(document.claimed_os, placed) : placed;
  const locale = localeConfig(request);
  const config: CamoufoxConfig = Object.fromEntries(
    Object.entries({ ...shown, ...locale }).filter(
      ([key]) =>
        !host.removedProperties.has(key) &&
        !NEVER_APPLIED.includes(key) &&
        !FROM_THE_DISPLAY.includes(key),
    ),
  );
  validateConfig(config, host.properties);
  const region = locale['locale:region'];
  const paper = paperOf(document.claimed_os, typeof region === 'string' ? region : '');
  const menuBar = MENU_BAR_HEIGHT[document.claimed_os];
  const preferences = {
    ...basePreferences(pdfPath),
    ...paperPreferences(paper),
    'webgl.enable-webgl2': generated.webgl2,
    'intl.locale.requested': firefoxUiLocale(request.locale, host.locales),
    ...webgpuPreferences(document.claimed_os, config),
    ...(document.claimed_os === 'macos' && { 'ui.key.accelKey': MAC_SHORTCUT_KEY }),
    ...(menuBar > 0 && { [MENU_BAR_PREFERENCE]: menuBar }),
  };
  return {
    // No window is larger (`shownWindow`): a page reads this as its screen.
    display: { width: screen.width, height: screen.height, depth: 24 },
    menuBar,
    layout: keyboardLayoutOf(request.locale, document.claimed_os),
    config,
    configEnv: { ...configEnvironment(config), ...preferenceEnvironment(preferences) },
    fontconfig: personaFontconfig(
      document.claimed_os,
      host.fontconfig[document.claimed_os],
      host.installDir,
    ),
    preferences,
    paper,
    cpus: personaCpus(document.seed, document.native.hardware_concurrency, host.cpus),
    proxy: {
      server: request.proxy.server,
      username: request.proxy.username,
      password: request.proxy.password,
    },
  };
}

/** The value of `KAGE_CPU_LIST` for a plan. */
export function cpuListOf(plan: LaunchPlan): string {
  return formatCpuList(plan.cpus);
}
