import type { ClaimedOs } from '@kage/contract';

import {
  OSCPU,
  cardFits,
  firefoxUserAgentOf,
  plausibleRenderer,
  type CamoufoxConfig,
} from './fingerprint.js';

/**
 * The checks a device drawn by the second generator has to pass (ADR 0019).
 *
 * A device that fails one is refused whole: no value of it is corrected or
 * kept. Each check is one entry of one of the lists below, so that one can
 * be taken out or added without touching another, and a refusal names them.
 */

/** What of a recorded device becomes a persona, as the browser it was read in gave it. */
export interface RecordedDevice {
  readonly navigator: {
    readonly userAgent: string;
    readonly appVersion: string;
    readonly platform: string;
    readonly oscpu: string;
    readonly hardwareConcurrency: number;
    readonly maxTouchPoints: number;
  };
  readonly screen: {
    readonly width: number;
    readonly height: number;
    readonly colorDepth: number;
    readonly pixelDepth: number;
  };
  readonly window: {
    readonly outerWidth: number;
    readonly outerHeight: number;
    readonly screenX: number;
    readonly screenY: number;
    readonly devicePixelRatio: number;
  };
  readonly gpu: { readonly vendor: string; readonly renderer: string };
}

const TEXTS = {
  navigator: ['userAgent', 'appVersion', 'platform', 'oscpu'],
  gpu: ['vendor', 'renderer'],
} as const;
const NUMBERS = {
  navigator: ['hardwareConcurrency', 'maxTouchPoints'],
  screen: ['width', 'height', 'colorDepth', 'pixelDepth'],
  window: ['outerWidth', 'outerHeight', 'screenX', 'screenY', 'devicePixelRatio'],
} as const;

/** Reads the parts of a record a persona is made of; `null` when one is missing or of another type. */
export function recordedDevice(record: Readonly<Record<string, unknown>>): RecordedDevice | null {
  const read: Record<string, Record<string, string | number>> = {};
  for (const [names, type] of [
    [TEXTS, 'string'],
    [NUMBERS, 'number'],
  ] as const) {
    for (const [part, fields] of Object.entries(names)) {
      const from = record[part];
      if (typeof from !== 'object' || from === null) {
        return null;
      }
      const into = (read[part] ??= {});
      for (const field of fields as readonly string[]) {
        const value = (from as Record<string, unknown>)[field];
        if (typeof value !== type || value === '') {
          return null;
        }
        into[field] = value as string | number;
      }
    }
  }
  return read as unknown as RecordedDevice;
}

/** What a check knows besides the device. */
export interface CheckFacts {
  readonly os: ClaimedOs;
  /** Firefox major of the installed build. */
  readonly major: number;
}

/** A check: its name in a refusal, and whether it refuses. */
export interface Check<T> {
  readonly name: string;
  readonly refuses: (subject: T, facts: CheckFacts) => boolean;
}

/** `navigator.platform` and `navigator.appVersion` of a Firefox on each system. */
const PLATFORM: Readonly<Record<ClaimedOs, readonly [platform: string, appVersion: string]>> = {
  windows: ['Win32', '5.0 (Windows)'],
  macos: ['MacIntel', '5.0 (Macintosh)'],
  linux: ['Linux x86_64', '5.0 (X11)'],
};

/** The system part of a stock Firefox's `User-Agent`. */
const USER_AGENT_SYSTEM: Readonly<Record<ClaimedOs, string>> = {
  windows: 'Windows NT 10.0; Win64; x64',
  macos: 'Macintosh; Intel Mac OS X 10.15',
  linux: 'X11; Linux x86_64',
};

/** The Firefox major a `User-Agent` names, or `null`. */
export function firefoxMajorOf(userAgent: string): number | null {
  const major = /Firefox\/(\d+)\.0$/.exec(userAgent)?.[1];
  return major === undefined ? null : Number(major);
}

/**
 * A recorded `User-Agent` as the installed browser's. The records are of
 * Firefox 139 to 148; the version is the one part of a device that is
 * written new, because the browser that runs is another.
 */
export function currentUserAgent(userAgent: string, major: number): string | null {
  const recorded = firefoxMajorOf(userAgent);
  try {
    return recorded === null ? null : firefoxUserAgentOf(userAgent, recorded, major);
  } catch {
    return null;
  }
}

/** The widest frame a maximised Windows window has over its screen's edges. */
const MOST_FRAME = 8;

/**
 * The windows that are taken: one in the screen's corner, and a Windows one
 * maximised with its frame over the edges (ADR 0019). The launch plan shows
 * the second without that frame, as every persona's (`shownWindow`). It would
 * place any other window too, but a device is taken here only when little of
 * its window has to change.
 */
function canBeShown({ screen, window }: RecordedDevice, os: ClaimedOs): boolean {
  const { outerWidth, outerHeight, screenX, screenY } = window;
  if (outerWidth <= 0 || outerHeight <= 0 || screenX !== screenY) {
    return false;
  }
  if (screenX === 0) {
    return outerWidth <= screen.width && outerHeight <= screen.height;
  }
  const frame = -screenX;
  return (
    os === 'windows' &&
    frame > 0 &&
    frame <= MOST_FRAME &&
    outerWidth === screen.width + 2 * frame &&
    outerHeight <= screen.height + 2 * frame
  );
}

/**
 * The card name Firefox reports under its strict privacy mode
 * (`privacy.resistFingerprinting`), whose other answers a persona does not give.
 */
const PRIVACY_MODE_RENDERER = 'Mozilla';

/**
 * Firefox's name for every GeForce older than the 400 series. None of them
 * has an output for a screen wider than 2560 pixels.
 */
const OLD_GEFORCE = 'GeForce 8800 GTX';
const OLD_GEFORCE_WIDTH = 2560;

/** What is checked before the device's WebGL values are looked up. */
export const DEVICE_CHECKS: readonly Check<RecordedDevice>[] = [
  {
    name: 'user_agent',
    refuses: ({ navigator }, { os, major }) =>
      currentUserAgent(navigator.userAgent, major) !==
      `Mozilla/5.0 (${USER_AGENT_SYSTEM[os]}; rv:${String(major)}.0) Gecko/20100101 Firefox/${String(major)}.0`,
  },
  {
    name: 'system',
    refuses: ({ navigator }, { os }) =>
      navigator.platform !== PLATFORM[os][0] ||
      navigator.appVersion !== PLATFORM[os][1] ||
      navigator.oscpu !== OSCPU[os],
  },
  // The build advises against any other ratio than one, and Kage's classes
  // are the sizes of whole panels.
  { name: 'pixel_ratio', refuses: ({ window }) => window.devicePixelRatio !== 1 },
  { name: 'window_position', refuses: (device, { os }) => !canBeShown(device, os) },
  {
    name: 'graphics_card',
    refuses: ({ gpu }, { os }) =>
      gpu.renderer === PRIVACY_MODE_RENDERER || !plausibleRenderer(os, gpu.renderer),
  },
  {
    // The rule of every new persona (F303).
    name: 'card_and_processors',
    refuses: ({ gpu, navigator }, { os }) =>
      !cardFits(os, gpu.renderer, navigator.hardwareConcurrency),
  },
  {
    name: 'card_and_screen',
    refuses: ({ gpu, screen }) =>
      gpu.renderer.includes(OLD_GEFORCE) && screen.width > OLD_GEFORCE_WIDTH,
  },
];

/** WebGL's `MAX_DRAW_BUFFERS`, which Firefox 156 never reports above 8. */
const MAX_DRAW_BUFFERS = '34852';
const MOST_DRAW_BUFFERS = 8;
/** WebGL's `ALIASED_LINE_WIDTH_RANGE`: WebGL 1 and 2 share it since Firefox 147. */
const LINE_WIDTH_RANGE = '33902';
/** An extension Firefox 156 has on every Windows device and 146 on none. */
const DEPTH_CLAMP = 'EXT_depth_clamp';
/** An extension Firefox 146 could have and 156 never has. */
const GONE_AT_156 = 'WEBGL_compressed_texture_pvrtc';

const contextsOf = (config: CamoufoxConfig): readonly ('webGl' | 'webGl2')[] =>
  config['webGl2:parameters'] === undefined ? ['webGl'] : ['webGl', 'webGl2'];
const parameterOf = (config: CamoufoxConfig, context: string, name: string): unknown =>
  (config[`${context}:parameters`] as Record<string, unknown> | undefined)?.[name];
const extensionsOf = (config: CamoufoxConfig, context: string): readonly unknown[] => {
  const extensions = config[`${context}:supportedExtensions`];
  return Array.isArray(extensions) ? extensions : [];
};

/**
 * What is checked in the whole configuration: the WebGL values a Firefox
 * 146 record has and a Firefox 156 does not (ADR 0019 lists every value
 * that differs between the two).
 */
export const CONFIG_CHECKS: readonly Check<CamoufoxConfig>[] = [
  {
    name: 'webgl_extensions',
    refuses: (config, { os }) =>
      contextsOf(config).some((context) => {
        const extensions = extensionsOf(config, context);
        return (
          extensions.length === 0 ||
          (os === 'windows' && !extensions.includes(DEPTH_CLAMP)) ||
          extensions.includes(GONE_AT_156)
        );
      }),
  },
  {
    name: 'webgl_parameters',
    refuses: (config) => {
      const ranges = contextsOf(config).map((context) =>
        JSON.stringify(parameterOf(config, context, LINE_WIDTH_RANGE)),
      );
      return (
        ranges.some((range) => range !== ranges[0]) ||
        contextsOf(config).some((context) => {
          const buffers = parameterOf(config, context, MAX_DRAW_BUFFERS);
          return typeof buffers === 'number' && buffers > MOST_DRAW_BUFFERS;
        })
      );
    },
  },
];

/** The names of the checks that refuse, in their order. */
export function refusedBy<T>(checks: readonly Check<T>[], subject: T, facts: CheckFacts): string[] {
  return checks.filter((check) => check.refuses(subject, facts)).map((check) => check.name);
}
