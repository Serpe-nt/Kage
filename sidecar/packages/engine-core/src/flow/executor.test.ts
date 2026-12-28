import { Script } from 'node:vm';

import type { CaptureOptions, FlowAction, FlowEvent, FlowPace, PageResult } from '@kage/contract';
import { EXAMPLES, MAX_URL_LENGTH } from '@kage/contract';
import { describe, expect, it, vi } from 'vitest';

import {
  GatedInput,
  HUMAN_BOUNDS,
  Human,
  InputGrant,
  motorProfile,
  withInputGrant,
  tempo,
  type Clock,
  systemClock,
  type InputDevice,
  type PageSurface,
} from '../behavior/index.js';
import { lookExpression } from '../behavior/look.js';
import { ConsoleLog } from '../console-log.js';
import { silentLog } from '../engine.js';
import { SeededRandom } from '../seeded-random.js';
import { seenLook } from '../testing/seen-look.js';

import {
  CAPTURE_RESERVE_MS,
  DEFAULT_STEP_TIMEOUT_MS,
  SCROLL_RESERVE_MS,
  NAVIGATION_WATCH_MS,
  PERMIT_WAIT_MS,
  FlowStepError,
  runFlow,
  type AskToAct,
  type FlowHost,
  type PageMark,
  type ShortcutKey,
} from './executor.js';
import { addressWalker, urlMatcher } from './url-glob.js';
import {
  dateTakenExpression,
  keysPlaceExpression,
  NOTE_FOCUS,
  READ_ALL_SELECTED,
  READ_PICKER,
  type KeysPlace,
} from './field.js';
import { choiceExpression, selectExpression, type SelectState } from './select.js';

const pageResult = structuredClone(EXAMPLES['PageResult']?.[0]) as PageResult;
const capture: CaptureOptions = {
  dom: true,
  raw: false,
  xhr: null,
  console: false,
  screenshot: null,
  pdf: null,
};

/** An element that is there to be seen, on the page of a rig with a hand. */
const seenThere: PageSurface['look'] = (_selector, at) =>
  Promise.resolve(
    seenLook({ x: 500, y: 300, width: 140, height: 40 }, at, { width: 1200, height: 800 }),
  );

/** Runs a flow that asks before it acts, `answer` being how it is answered. */
async function asked(
  actions: FlowAction[],
  answer: AskToAct,
  { host, calls }: ReturnType<typeof rig> = rig(),
  signal?: AbortSignal,
) {
  const events: FlowEvent[] = [];
  const ask: AskToAct = (index, gaveUp) => {
    calls.push(`ask ${String(index)}`);
    return answer(index, gaveUp);
  };
  const { ok } = await runFlow(
    { actions, capture },
    host,
    (event) => events.push(event),
    Date.now,
    signal,
    ask,
  );
  const errors = events.map((event) => (event.type === 'step' ? event.error : null));
  return { ok, calls, error: errors.at(-1) ?? null };
}

/** A context that only writes down what a flow asked of it. */
function rig(
  options: {
    missing?: string[];
    text?: string;
    select?: Partial<SelectState> | null;
    /** What has the keys after the click of a `type`, look by look; the field unless said. */
    places?: KeysPlace[];
    /** Whether a date's field holds the text afterwards. */
    dateTaken?: boolean;
    /** Whether the page lets the text in a field be selected; it does unless said. */
    selects?: boolean;
    shortcutKey?: ShortcutKey;
    /** How many looks find a window of a field's own open. */
    pickers?: number;
    /** That the browser ended meanwhile. */
    ended?: string;
    /** The value a select has after the choice in place of the one asked for. */
    other?: string;
    /** An element that is there and shows nothing. */
    unshown?: string;
    /** The tab has no page to go back to. */
    nowhere?: boolean;
    /** How long a click of the hand waited for a busy page. */
    waited?: number;
  } = {},
) {
  const calls: string[] = [];
  /** Until when each human scroll was told it may go on. */
  const scrollDeadlines: number[] = [];
  const note =
    (name: string) =>
    (...parameters: unknown[]) => {
      calls.push([name, ...parameters.filter((value) => typeof value !== 'object')].join(' '));
      return Promise.resolve();
    };
  const human = {
    shows: (selector: string) =>
      selector === options.unshown
        ? Promise.reject(new Error(`${selector} is in the page but not shown`))
        : Promise.resolve(),
    click: async (selector: string) => {
      await note('human.click')(selector);
      return options.waited ?? 0;
    },
    hover: (selector: string) => note('human.hover')(selector),
    type: note('human.type'),
    press: note('human.press'),
    types: () => true,
    shutPicker: note('human.shutPicker'),
    chord: (modifiers: string[], key: string) => note('human.chord')(modifiers.join('+'), key),
    goBack: async (key: string, last?: () => void) => {
      last?.();
      await note('human.goBack')(key);
    },
    scrollTo: (depth: number, deadline?: number) => {
      scrollDeadlines.push(deadline ?? Number.POSITIVE_INFINITY);
      return note('human.scroll')(depth);
    },
    // What only a paced flow asks for: written down like everything else,
    // so that a flow without a pace shows that it asked for none of it.
    dwell: (ms: number, how: { wander: boolean }) => note('human.dwell')(ms, how.wander),
    drawPacedDwell: () => {
      calls.push('human.drawPacedDwell');
      return 5000;
    },
    drawThinking: () => {
      calls.push('human.drawThinking');
      return 500;
    },
  } as unknown as Human;
  let pickers = options.pickers ?? 0;
  const missing = new Set(options.missing ?? []);
  const host: FlowHost = {
    human: () => Promise.resolve(human),
    log: silentLog,
    typos: true,
    goto: note('goto'),
    back: async (timeout, by) => {
      // The keys go first, as in a session; the watch for the page before is the host's.
      await by?.(() => {
        calls.push('may go back');
      });
      if (options.nowhere === true) {
        throw new FlowStepError('there is no page to go back to: the history of the tab ends here');
      }
      await note('back')(timeout);
    },
    waitForSelector: (selector, timeout) =>
      missing.has(selector)
        ? Promise.reject(new Error('Timeout'))
        : note('waitForSelector')(selector, timeout),
    waitForUrl: (glob) =>
      glob === '**/never' ? Promise.reject(new Error('Timeout')) : note('waitForUrl')(glob),
    waitForNetworkIdle: note('waitForNetworkIdle'),
    waitForTime: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
    mark: () => ({ response: null, address: 'https://example.org/' }),
    waitForNavigation: async (since, timeout) => {
      await note('waitForNavigation')(since, timeout);
      return false;
    },
    exists: (selector) => Promise.resolve(!missing.has(selector)),
    text: () => Promise.resolve(options.text ?? 'Listing, page 2'),
    selectState: () =>
      Promise.resolve(
        options.select === null
          ? null
          : { is: 'offered', steps: 2, open: false, option: '#s > option', ...options.select },
      ),
    otherChoice: () => Promise.resolve(options.other ?? null),
    noteKeys: () => Promise.resolve(),
    keysPlace: () => {
      const places = options.places ?? [];
      return Promise.resolve(
        (places.length > 1 ? places.shift() : places[0]) ?? {
          takes: true,
          at: 'input',
          dated: options.dateTaken !== undefined,
          filled: false,
        },
      );
    },
    allSelected: () => Promise.resolve(options.selects ?? true),
    shortcutKey: options.shortcutKey ?? 'Control',
    dateTaken: () => Promise.resolve(options.dateTaken ?? true),
    pickerOpen: () => {
      pickers -= 1;
      return Promise.resolve(pickers >= 0);
    },
    browserEnded: () => Promise.resolve(options.ended ?? null),
    driver: {
      click: note('driver.click'),
      hover: note('driver.hover'),
      fill: note('driver.fill'),
      press: note('driver.press'),
      select: note('driver.select'),
      scroll: note('driver.scroll'),
    },
    extract: (asked) => {
      calls.push(`extract dom=${String(asked.dom)}`);
      return Promise.resolve(pageResult);
    },
    screenshot: (asked) => {
      calls.push(`screenshot ${asked.format}`);
      return Promise.resolve(pageResult);
    },
    pdf: () => {
      calls.push('pdf');
      return Promise.resolve(pageResult);
    },
    // A page that opens no tab (F184): the flow's page stays in front.
    keepFront: () => Promise.resolve(0),
    openedTabs: () => [],
  };
  const events: FlowEvent[] = [];
  const outcome = (actions: FlowAction[], timeout?: number, now?: () => number) =>
    runFlow(
      { actions, capture, ...(timeout === undefined ? {} : { timeout_ms: timeout }) },
      host,
      (event) => events.push(event),
      now,
    );
  /** Runs a flow and says whether every step succeeded. */
  const run = async (actions: FlowAction[], timeout?: number, now?: () => number) =>
    (await outcome(actions, timeout, now)).ok;
  return { calls, events, run, outcome, host, scrollDeadlines };
}

describe('what the hand asks a page', () => {
  it('is a script the page can read', () => {
    for (const script of [
      lookExpression('#a', null),
      lookExpression('#a', { x: 1, y: 2 }),
      selectExpression('#a', 'b'),
      choiceExpression('#a', 'b'),
      keysPlaceExpression('#a'),
      dateTakenExpression('0909'),
      NOTE_FOCUS,
      READ_ALL_SELECTED,
      READ_PICKER,
    ]) {
      expect(() => new Script(script), script.slice(0, 200)).not.toThrow();
    }
  });
});

describe('the flow executor', () => {
  it('finishes the step under way and begins no other once its caller went away (F175)', async () => {
    const { calls, events, host } = rig();
    const hungUp = new AbortController();
    const goto = host.goto.bind(host);
    host.goto = async (url, timeoutMs) => {
      await goto(url, timeoutMs);
      // The caller hangs up while the first page is being asked for.
      if (url.endsWith('/a')) {
        hungUp.abort();
      }
    };
    const outcome = await runFlow(
      {
        actions: [
          { action: 'goto', url: 'https://example.org/a' },
          { action: 'wait_for', ms: 0 },
          { action: 'goto', url: 'https://example.org/b' },
        ],
        capture,
      },
      host,
      (event) => events.push(event),
      Date.now,
      hungUp.signal,
    );
    expect(outcome).toEqual({ ok: false, dwellMs: 0, stopped: true });
    // The page under way came; nothing after it was asked for.
    expect(calls.filter((call) => call.startsWith('goto'))).toEqual([
      `goto https://example.org/a ${DEFAULT_STEP_TIMEOUT_MS}`,
    ]);
    expect(
      events.map((event) => (event.type === 'step' ? [event.action, event.ok] : event)),
    ).toEqual([['goto', true]]);
  });

  it('watches for a navigation from the click on, a page that was busy waited for (F739)', async () => {
    for (const [waited, watch] of [
      [0, 1200],
      [500, 700],
      [4000, 0],
    ] as const) {
      const { calls, run } = rig({ waited });
      expect(await run([{ action: 'click', selector: '#a' }])).toBe(true);
      expect(calls.filter((call) => call.startsWith('waitForNavigation'))).toEqual([
        `waitForNavigation ${String(watch)}`,
      ]);
    }
  });

  it('does every step through the mouse and keyboard unless told otherwise', async () => {
    const { calls, events, run } = rig();
    const ok = await run([
      { action: 'goto', url: 'https://example.org/' },
      { action: 'click', selector: '#a' },
      { action: 'hover', selector: '#b' },
      { action: 'type', selector: '#q', text: 'used cars' },
      { action: 'press', key: 'Enter' },
      { action: 'scroll', depth: 0.5 },
      { action: 'select', selector: '#sort', value: 'price' },
      { action: 'back' },
    ]);
    expect(ok).toBe(true);
    expect(calls).toEqual([
      `goto https://example.org/ ${DEFAULT_STEP_TIMEOUT_MS}`,
      `waitForSelector #a ${DEFAULT_STEP_TIMEOUT_MS}`,
      'human.click #a',
      'waitForNavigation 1200',
      `waitForSelector #b ${DEFAULT_STEP_TIMEOUT_MS}`,
      'human.hover #b',
      `waitForSelector #q ${DEFAULT_STEP_TIMEOUT_MS}`,
      'human.click #q',
      'human.type used cars',
      'human.press Enter',
      'waitForNavigation 1200',
      'human.scroll 0.5',
      `waitForSelector #sort ${DEFAULT_STEP_TIMEOUT_MS}`,
      // A select is opened by a click and chosen with the keyboard: two options down.
      'human.click #sort',
      'human.press ArrowDown',
      'human.press ArrowDown',
      'human.press Enter',
      // The keyboard's way back is watched by the host like the driver's.
      'may go back',
      'human.goBack Control',
      `back ${DEFAULT_STEP_TIMEOUT_MS}`,
    ]);
    expect(
      events.map((event) =>
        event.type === 'step' ? [event.index, event.action, event.ok] : event,
      ),
    ).toEqual(
      ['goto', 'click', 'hover', 'type', 'press', 'scroll', 'select', 'back'].map(
        (action, index) => [index, action, true],
      ),
    );
    expect(
      events.every(
        (event) => event.type === 'step' && event.capture === null && event.error === null,
      ),
    ).toBe(true);
  });

  it('keeps the flow’s page in front of a tab it opened, between a click and its keys too, and reports the tab with its step (F184)', async () => {
    const { calls, events, run, host } = rig();
    host.keepFront = () => {
      calls.push('keepFront');
      return Promise.resolve(0);
    };
    // The browser reports the tab the link opened once.
    let reported = false;
    host.openedTabs = () => {
      if (reported || !calls.includes('human.click #blank')) {
        return [];
      }
      reported = true;
      return ['https://example.org/terms'];
    };
    const ok = await run([
      { action: 'goto', url: 'https://example.org/' },
      { action: 'click', selector: '#blank' },
      { action: 'wait_for', ms: 0 },
      { action: 'type', selector: '#q', text: 'hello' },
    ]);
    expect(ok).toBe(true);
    expect(calls).toEqual([
      'keepFront',
      `goto https://example.org/ ${DEFAULT_STEP_TIMEOUT_MS}`,
      'keepFront',
      'keepFront',
      `waitForSelector #blank ${DEFAULT_STEP_TIMEOUT_MS}`,
      'human.click #blank',
      'waitForNavigation 1200',
      'keepFront',
      // A step that only reads sends no input: nothing to keep before it.
      'keepFront',
      'keepFront',
      `waitForSelector #q ${DEFAULT_STEP_TIMEOUT_MS}`,
      'human.click #q',
      // The click may have opened a tab: the keys are for the flow's page.
      'keepFront',
      'human.type hello',
      'keepFront',
    ]);
    expect(
      events.map((event) => (event.type === 'step' ? [event.action, event.opened_tabs] : event)),
    ).toEqual([
      ['goto', []],
      ['click', ['https://example.org/terms']],
      ['wait_for', []],
      ['type', []],
    ]);
  });

  it('fails the step whose input could not be kept on the flow’s page, and ends the flow there (F184)', async () => {
    const { calls, events, run, host } = rig();
    host.keepFront = () => {
      calls.push('keepFront');
      return calls.includes('human.click #q')
        ? Promise.reject(
            new FlowStepError(
              "a tab the page opened (https://ads.example/) stays in front of the flow's page",
            ),
          )
        : Promise.resolve(0);
    };
    const ok = await run([
      { action: 'type', selector: '#q', text: 'hello' },
      { action: 'click', selector: '#next' },
    ]);
    expect(ok).toBe(false);
    // Not one key went out after the click that lost the page.
    expect(calls.filter((call) => call.startsWith('human.'))).toEqual(['human.click #q']);
    expect(events).toEqual([
      expect.objectContaining({
        action: 'type',
        ok: false,
        error: "a tab the page opened (https://ads.example/) stays in front of the flow's page",
      }),
    ]);
  });

  it('types how an option far down the list begins, and goes on with the arrow keys (F698)', async () => {
    const list = {
      offered: Array.from({ length: 240 }, (_, nth) => `Item ${String(nth + 1)}`),
      wanted: 19,
      others: [],
    };
    const { calls, run } = rig({ select: { steps: -130, list } });
    expect(await run([{ action: 'select', selector: '#s', value: 'v' }])).toBe(true);
    expect(calls.filter((call) => call.startsWith('human.'))).toEqual([
      'human.click #s',
      ...Array.from('item 25').map((key) => `human.press ${key}`),
      ...Array.from({ length: 5 }, () => 'human.press ArrowUp'),
      'human.press Enter',
    ]);
  });

  it('types it again where the keys were too far apart for the list (F698)', async () => {
    const offered = Array.from({ length: 240 }, (_, nth) => String(1790 + nth));
    const { calls, host } = rig({
      select: { steps: 237, list: { offered, wanted: 237, others: [] } },
    });
    const human = await host.human();
    let stalls = 1;
    const press = human.press.bind(human);
    human.press = async (key) => {
      if (key === '7' && stalls > 0) {
        stalls -= 1;
        await wait(900);
      }
      await press(key);
    };
    const events: FlowEvent[] = [];
    await runFlow(
      { actions: [{ action: 'select', selector: '#s', value: '2027' }], capture },
      host,
      (event) => events.push(event),
    );
    expect(events).toMatchObject([{ action: 'select', ok: true }]);
    expect(calls.filter((call) => call.startsWith('human.press')).join('')).toBe(
      ['2', '0', '2', '7', '2', '0', '2', '7', 'Enter'].map((key) => `human.press ${key}`).join(''),
    );
  }, 15_000);

  it('uses the driver for a step that says human: false', async () => {
    const { calls, run } = rig({ select: { steps: -2 } });
    expect(
      await run([
        { action: 'click', selector: '#a', human: false, timeout_ms: 900 },
        { action: 'hover', selector: '#b', human: false },
        { action: 'type', selector: '#q', text: 'x', human: false },
        { action: 'press', key: 'Enter', human: false },
        { action: 'scroll', depth: 1, human: false },
        { action: 'select', selector: '#s', value: 'v', human: false },
        { action: 'back', human: false },
        // Upwards in a select: the wanted option is two above the selected one.
        { action: 'select', selector: '#s', value: 'v' },
      ]),
    ).toBe(true);
    // A driver action gets what is left of its step's time after the wait
    // for its element (review of #96): the step's budget, less the few
    // milliseconds the wait took here, rounded up to the hundred.
    const budget = (call: string) =>
      call.replace(
        /^(driver\.(?:click|hover|fill|select) .*) (\d+)$/,
        (_, head: string, ms: string) => `${head} ~${String(Math.ceil(Number(ms) / 100) * 100)}`,
      );
    expect(calls.filter((call) => !call.startsWith('waitForSelector')).map(budget)).toEqual([
      'driver.click #a ~900',
      `driver.hover #b ~${DEFAULT_STEP_TIMEOUT_MS}`,
      `driver.fill #q x ~${DEFAULT_STEP_TIMEOUT_MS}`,
      'driver.press Enter',
      'driver.scroll 1',
      `driver.select #s v ~${DEFAULT_STEP_TIMEOUT_MS}`,
      `back ${DEFAULT_STEP_TIMEOUT_MS}`,
      'human.click #s',
      'human.press ArrowUp',
      'human.press ArrowUp',
      'human.press Enter',
    ]);
  });

  it('gives a driver action only what is left of its step’s time after the wait for its element (review of #96)', async () => {
    const given: number[] = [];
    const base = rig().host;
    const host: FlowHost = {
      ...base,
      waitForSelector: () => new Promise((resolve) => setTimeout(resolve, 300)),
      driver: {
        ...base.driver,
        click: (_selector, timeout) => {
          given.push(timeout);
          return Promise.resolve();
        },
        hover: (_selector, timeout) => {
          given.push(timeout);
          return Promise.resolve();
        },
        fill: (_selector, _text, timeout) => {
          given.push(timeout);
          return Promise.resolve();
        },
        select: (_selector, _value, timeout) => {
          given.push(timeout);
          return Promise.resolve();
        },
      },
    };
    const outcome = await runFlow(
      {
        actions: [
          { action: 'click', selector: '#a', human: false, timeout_ms: 1000 },
          { action: 'hover', selector: '#a', human: false, timeout_ms: 1000 },
          { action: 'type', selector: '#a', text: 'x', human: false, timeout_ms: 1000 },
          { action: 'select', selector: '#a', value: 'v', human: false, timeout_ms: 1000 },
        ],
        capture,
      },
      host,
      () => undefined,
    );
    expect(outcome.ok).toBe(true);
    expect(given).toHaveLength(4);
    for (const timeout of given) {
      // Never the whole budget again: what the 300 ms wait left of it.
      expect(timeout).toBeLessThanOrEqual(1000 - 300 + 20);
      expect(timeout).toBeGreaterThan(500);
    }
  });

  it('fails a Tab of the driver’s that left the page, and has the hand go back', async () => {
    for (const [key, left, back] of [
      ['Tab', true, ['back false']],
      ['Shift+Tab', true, ['back true']],
      ['Tab', false, []],
      ['Control+A', true, []],
    ] as const) {
      for (const paced of [false, true]) {
        const { host } = rig();
        const events: FlowEvent[] = [];
        const did: string[] = [];
        const human = {
          backByTab: (forwards: boolean) => {
            did.push(`back ${String(forwards)}`);
            return Promise.resolve();
          },
        } as unknown as Human;
        await runFlow(
          {
            actions: [{ action: 'press', key, human: false }],
            capture,
            ...(paced ? { behavior: { pace: {} } } : {}),
          },
          { ...host, human: () => Promise.resolve(human), tabLeft: () => Promise.resolve(left) },
          (event) => events.push(event),
        );
        const errors = events.flatMap((event) => (event.type === 'step' ? [event.error] : []));
        expect(errors, key).toEqual([back.length > 0 ? '`Tab` left the page' : null]);
        expect(did, key).toEqual([...back]);
      }
    }
  });

  it('fails a step whose input the host says did not reach the page, and ends the flow there (F413)', async () => {
    const lost = 'the page got none of it';
    const runs = async (fails: boolean) => {
      const { host, calls } = rig();
      const events: FlowEvent[] = [];
      const hover = () =>
        fails ? Promise.reject(new Error('cannot be reached')) : Promise.resolve();
      await runFlow(
        {
          actions: [
            { action: 'press', key: 'Tab', human: false },
            { action: 'hover', selector: '#a', human: false },
            { action: 'press', key: 'Tab', human: false },
          ],
          capture,
        },
        {
          ...host,
          driver: { ...host.driver, hover },
          watchInput: (action) =>
            Promise.resolve(
              action.action === 'press'
                ? null
                : (thrown) => Promise.resolve(fails === (thrown !== undefined) ? lost : null),
            ),
        },
        (event) => events.push(event),
      );
      expect(calls.filter((call) => call.startsWith('driver.press'))).toHaveLength(1);
      return events.flatMap((event) => (event.type === 'step' ? [event.error] : []));
    };
    expect(await runs(false)).toEqual([null, lost]);
    expect(await runs(true)).toEqual([null, `cannot be reached; ${lost}`]);
  });

  it('reports a driver action that ran out of what was left of its step’s time with the step’s budget (F255)', async () => {
    const stepErrorOf = (events: readonly FlowEvent[]): string | null => {
      const first = events[0];
      return first !== undefined && 'error' in first && typeof first.error === 'string'
        ? first.error
        : null;
    };
    const base = rig().host;
    // The driver's own words for its timeout name the time it was given,
    // what the wait for the element left of the step's.
    const late = (timeout: number) => {
      const error = new Error(`locator.click: Timeout ${String(timeout)}ms exceeded.\nCall log: …`);
      error.name = 'TimeoutError';
      return Promise.reject(error);
    };
    const host: FlowHost = {
      ...base,
      driver: {
        ...base.driver,
        click: (_selector, timeout) => late(timeout),
        hover: (_selector, timeout) => late(timeout),
        fill: (_selector, _text, timeout) => late(timeout),
        select: (_selector, _value, timeout) => late(timeout),
      },
    };
    const steps: FlowAction[] = [
      { action: 'click', selector: '#a', human: false, timeout_ms: 1000 },
      { action: 'hover', selector: '#a', human: false, timeout_ms: 1000 },
      { action: 'type', selector: '#a', text: 'x', human: false, timeout_ms: 1000 },
      { action: 'select', selector: '#a', value: 'v', human: false, timeout_ms: 1000 },
    ];
    const errors: (string | null)[] = [];
    for (const step of steps) {
      for (const pace of [undefined, {}]) {
        const events: FlowEvent[] = [];
        await runFlow(
          { actions: [step], capture, ...(pace === undefined ? {} : { behavior: { pace } }) },
          host,
          (event) => events.push(event),
        );
        errors.push(stepErrorOf(events));
      }
    }
    expect(errors).toEqual([
      'click did not finish within 1000 ms',
      'click did not finish within 1000 ms',
      'hover did not finish within 1000 ms',
      'hover did not finish within 1000 ms',
      'type did not finish within 1000 ms',
      'type did not finish within 1000 ms',
      'select did not finish within 1000 ms',
      'select did not finish within 1000 ms',
    ]);
    // Any other failure of the driver is reported in its own words.
    const refused: FlowHost = {
      ...base,
      driver: {
        ...base.driver,
        click: () => Promise.reject(new Error('locator.click: Element is not visible')),
      },
    };
    const events: FlowEvent[] = [];
    await runFlow(
      { actions: [{ action: 'click', selector: '#a', human: false }], capture },
      refused,
      (event) => events.push(event),
    );
    expect(stepErrorOf(events)).toBe('locator.click: Element is not visible');
  });

  it('gives a step its whole time where the host watches no input (F479)', async () => {
    const { calls, run } = rig();
    // Every look at the clock is a millisecond after the one before.
    let ms = Date.now();
    const clock = vi.spyOn(Date, 'now').mockImplementation(() => ms++);
    try {
      expect(await run([{ action: 'wait_for', selector: '#a' }])).toBe(true);
    } finally {
      clock.mockRestore();
    }
    expect(calls).toEqual([`waitForSelector #a ${DEFAULT_STEP_TIMEOUT_MS}`]);
  });

  it('waits for one condition, captures where asked, and checks what it is told to check', async () => {
    const { calls, events, run } = rig();
    expect(
      await run([
        { action: 'wait_for', selector: '#results' },
        { action: 'wait_for', url: '**/listing' },
        { action: 'wait_for', network_idle: true },
        { action: 'wait_for', ms: 5 },
        { action: 'extract', capture },
        { action: 'screenshot', options: { full_page: false, format: 'png' } },
        { action: 'pdf', options: {} },
        { action: 'assert', selector: '#results' },
        { action: 'assert', text_contains: 'page 2' },
      ]),
    ).toBe(true);
    expect(calls).toEqual([
      `waitForSelector #results ${DEFAULT_STEP_TIMEOUT_MS}`,
      'waitForUrl **/listing',
      `waitForNetworkIdle ${DEFAULT_STEP_TIMEOUT_MS}`,
      'extract dom=true',
      'screenshot png',
      'pdf',
    ]);
    const captured = events.filter((event) => event.type === 'step' && event.capture !== null);
    expect(captured.map((event) => (event.type === 'step' ? event.action : ''))).toEqual([
      'extract',
      'screenshot',
      'pdf',
    ]);
  });

  it.each<[string, FlowAction, string, Parameters<typeof rig>[0]]>([
    [
      'a missing element',
      { action: 'click', selector: '#gone', timeout_ms: 700 },
      'no element matched #gone within 700 ms',
      { missing: ['#gone'] },
    ],
    [
      'an address that never comes',
      { action: 'wait_for', url: '**/never', timeout_ms: 500 },
      'the URL did not match **/never within 500 ms',
      {},
    ],
    [
      'a timed wait longer than its step',
      { action: 'wait_for', ms: 5000, timeout_ms: 1000 },
      'a wait of 5000 ms does not fit in the 1000 ms the step has',
      {},
    ],
    [
      'two conditions at once',
      { action: 'wait_for', selector: '#a', ms: 5 },
      'wait_for takes exactly one of selector, url, network_idle and ms',
      {},
    ],
    [
      'no condition',
      { action: 'wait_for' },
      'wait_for takes exactly one of selector, url, network_idle and ms',
      {},
    ],
    [
      'an assertion without anything to assert',
      { action: 'assert' },
      'assert takes exactly one of selector and text_contains',
      {},
    ],
    [
      'a selector that matches nothing',
      { action: 'assert', selector: '#gone' },
      'no element matches #gone',
      { missing: ['#gone'] },
    ],
    [
      'a text that is not there',
      { action: 'assert', text_contains: 'page 3' },
      'the page text does not contain "page 3"',
      {},
    ],
    [
      'a select that is none',
      { action: 'select', selector: '#s', value: 'v' },
      '#s is not a select element',
      { select: null },
    ],
    [
      'an option that is not there',
      { action: 'select', selector: '#s', value: 'v' },
      '#s has no option with the value "v"',
      { select: { is: 'missing' } },
    ],
    // Keys that led nowhere are a failed step like the driver's (F38): a
    // way back that reports success moved nothing and says it did.
    [
      'a way back by the keyboard that leads nowhere',
      { action: 'back' },
      'there is no page to go back to: the history of the tab ends here',
      { nowhere: true },
    ],
    [
      'a way back by the driver that leads nowhere',
      { action: 'back', human: false },
      'there is no page to go back to: the history of the tab ends here',
      { nowhere: true },
    ],
  ])('fails a step for %s and runs nothing after it', async (_name, action, message, options) => {
    const { calls, events, run } = rig(options);
    expect(await run([action, { action: 'goto', url: 'https://example.org/after' }])).toBe(false);
    expect(events).toHaveLength(1);
    expect(events[0]).toMatchObject({
      type: 'step',
      index: 0,
      ok: false,
      error: message,
      capture: null,
    });
    expect(calls.some((call) => call.startsWith('goto'))).toBe(false);
  });

  it('lets a human scroll go on only as long as its step has time, less a reserve for the last flick', async () => {
    const { run, scrollDeadlines } = rig();
    const before = performance.now();
    expect(
      await run([
        { action: 'scroll', depth: 0.6 },
        { action: 'scroll', depth: 0.6, timeout_ms: 9000 },
        // Less time than the reserve: no flick is begun at all.
        { action: 'scroll', depth: 0.6, timeout_ms: 500 },
      ]),
    ).toBe(true);
    const after = performance.now();
    const [byDefault, given, none] = scrollDeadlines;
    // A page too long for the step is scrolled until then, and the step
    // ends inside its budget: it is not failed by the time it was given.
    expect(byDefault).toBeGreaterThanOrEqual(before + DEFAULT_STEP_TIMEOUT_MS - SCROLL_RESERVE_MS);
    expect(byDefault).toBeLessThanOrEqual(after + DEFAULT_STEP_TIMEOUT_MS - SCROLL_RESERVE_MS);
    expect(given).toBeLessThanOrEqual(after + 9000 - SCROLL_RESERVE_MS);
    expect(given).toBeLessThan(byDefault ?? 0);
    expect(none).toBeLessThanOrEqual(after);
  });

  it('ends a step that takes longer than its budget, and a flow that takes longer than its own', async () => {
    const stuck = rig();
    const events: FlowEvent[] = [];
    const { ok } = await runFlow(
      { actions: [{ action: 'wait_for', network_idle: true, timeout_ms: 120 }], capture },
      { ...stuck.host, waitForNetworkIdle: () => new Promise<void>(() => undefined) },
      (event) => events.push(event),
    );
    expect(ok).toBe(false);
    expect(events).toMatchObject([{ ok: false, error: 'wait_for did not finish within 120 ms' }]);

    // The clock of the flow has run out before its second step.
    const late = rig();
    let now = 0;
    const clock = () => {
      now += 600;
      return now;
    };
    expect(
      await late.run(
        [{ action: 'wait_for', ms: 1 }, { action: 'wait_for', ms: 1 }, { action: 'back' }],
        1000,
        clock,
      ),
    ).toBe(false);
    expect(late.events).toMatchObject([
      { index: 0, ok: true },
      { index: 1, ok: false, error: 'the budget of the flow ran out before this step' },
    ]);
  });

  it('reports a failure by its first line, whatever was thrown', async () => {
    const broken = rig();
    const events: FlowEvent[] = [];
    await runFlow(
      { actions: [{ action: 'goto', url: 'https://example.org/' }], capture },
      {
        ...broken.host,
        // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors -- a driver may reject with anything
        goto: () => Promise.reject('timeout: the page did not load\nCall log: ...'),
      },
      (event) => events.push(event),
    );
    expect(events).toMatchObject([{ ok: false, error: 'timeout: the page did not load' }]);
  });

  it('reports a step that failed while the page the tab was sent to never came as that timeout (QA round four, flow-01)', async () => {
    const waiting = rig();
    let asked = 0;
    const began: number[] = [];
    const unanswered = (stepBegan: number) => {
      asked += 1;
      began.push(stepBegan);
      return 'timeout: the page the tab was sent to (https://later.example/) did not answer';
    };
    const before = Date.now();
    waiting.host.unansweredNavigation = unanswered;
    const ok = await waiting.run([
      { action: 'goto', url: 'https://example.org/' },
      { action: 'click', selector: '#next' },
      { action: 'wait_for', url: '**/never', timeout_ms: 100 },
    ]);
    expect(ok).toBe(false);
    // Kage reads the code before the first colon: the page did not arrive.
    expect(waiting.events.at(-1)).toMatchObject({
      ok: false,
      error:
        'timeout: the page the tab was sent to (https://later.example/) did not answer; the step: the URL did not match **/never within 100 ms',
    });
    // Asked only for the step that failed, with when that step began.
    expect(asked).toBe(1);
    expect(began[0]).toBeGreaterThanOrEqual(before);
    expect(began[0]).toBeLessThanOrEqual(Date.now());

    // A failure that names the navigation's own error is reported as it is;
    // so is any failure while the tab waits for nothing.
    const failedGoto = rig();
    failedGoto.host.unansweredNavigation = unanswered;
    failedGoto.host.goto = () => Promise.reject(new Error('navigation_failed: no server answered'));
    await failedGoto.run([{ action: 'goto', url: 'https://example.org/' }]);
    expect(failedGoto.events).toMatchObject([
      { ok: false, error: 'navigation_failed: no server answered' },
    ]);
    const nothing = rig({ missing: ['#gone'] });
    nothing.host.unansweredNavigation = () => null;
    await nothing.run([
      { action: 'goto', url: 'https://example.org/' },
      { action: 'assert', selector: '#gone' },
    ]);
    expect(asked).toBe(1);
    expect(nothing.events.at(-1)).toMatchObject({ ok: false, error: 'no element matches #gone' });

    // A step that failed before it began (the pace's look, the tab in
    // front) met no navigation of its own: the host is told so.
    const front = rig();
    const told: number[] = [];
    front.host.unansweredNavigation = (stepBegan) => {
      told.push(stepBegan);
      return null;
    };
    front.host.keepFront = () =>
      Promise.reject(new FlowStepError('a tab the page opened stays in front'));
    await front.run([{ action: 'click', selector: '#next' }]);
    expect(told).toEqual([Number.NEGATIVE_INFINITY]);
    expect(front.events.at(-1)).toMatchObject({ error: 'a tab the page opened stays in front' });
  });

  it('counts a look at an empty tab against the time of the step before which it ends (F280)', async () => {
    const { calls, events, run, host } = rig({ missing: ['#gone'] });
    const within: (number | undefined)[] = [];
    let waits: number | null = 1500;
    host.keepFront = (ms) => {
      within.push(ms);
      // The second step's, before it begins; every other is not waited for.
      return Promise.resolve(within.length === 3 ? waits : 0);
    };
    const script: FlowAction[] = [
      { action: 'hover', selector: '#menu' },
      { action: 'click', selector: '#gone', timeout_ms: 4000 },
    ];
    expect(await run(script)).toBe(false);
    expect(within.slice(0, 1).concat(within[2])).toEqual([DEFAULT_STEP_TIMEOUT_MS, 4000]);
    // After a step that acted, a look is waited for in what is left of its
    // time: the persona's dwell and the flow's end come after it.
    expect(within[1]).toBeGreaterThan(DEFAULT_STEP_TIMEOUT_MS - 1000);
    expect(within[1]).toBeLessThanOrEqual(DEFAULT_STEP_TIMEOUT_MS);
    expect(events.at(-1)).toMatchObject({
      error:
        "no element matched #gone within 2500 ms (1500 ms of the step's time passed at a tab or a window the page had opened, or at a message of the browser's)",
    });
    // A look the step's time does not hold fails it, and it sends nothing.
    within.length = 0;
    calls.length = 0;
    waits = null;
    expect(await run(script)).toBe(false);
    expect(calls.filter((call) => call.includes('#gone'))).toEqual([]);
    expect(events.at(-1)).toMatchObject({
      action: 'click',
      error:
        "a tab or a window the page opened, or a message of the browser's, was still in front of the flow's page after the 4000 ms the step had",
    });
    // A step that only reads waits for no look, and one that acted is done
    // though the look after it is not over.
    within.length = 0;
    host.keepFront = (ms) => {
      within.push(ms);
      return Promise.resolve(within.length === 1 ? 0 : null);
    };
    expect(
      await run([
        { action: 'hover', selector: '#menu' },
        { action: 'wait_for', ms: 0 },
      ]),
    ).toBe(true);
    expect(within.at(-1)).toBe(0);
  });

  it('waits for a look after a step in what the step left of its time (F280)', async () => {
    const { run, host } = rig();
    const within: (number | undefined)[] = [];
    host.keepFront = (ms) => {
      within.push(ms);
      return Promise.resolve(0);
    };
    // The step itself takes 300 ms.
    host.driver.hover = () =>
      new Promise((resolve) => {
        setTimeout(resolve, 300);
      });
    expect(await run([{ action: 'hover', selector: '#menu', human: false }])).toBe(true);
    expect(within[0]).toBe(DEFAULT_STEP_TIMEOUT_MS);
    expect(within[1]).toBeLessThanOrEqual(DEFAULT_STEP_TIMEOUT_MS - 290);
    expect(within[1]).toBeGreaterThan(DEFAULT_STEP_TIMEOUT_MS - 1000);
  });

  it('reports a wait for an address in the words of the context when it has better ones', async () => {
    const { host } = rig();
    const events: FlowEvent[] = [];
    const error = 'the URL matched **/slow, and its page did not finish loading within 300 ms';
    await runFlow(
      { actions: [{ action: 'wait_for', url: '**/slow', timeout_ms: 300 }], capture },
      { ...host, waitForUrl: () => Promise.reject(new FlowStepError(error)) },
      (event) => events.push(event),
    );
    expect(events).toMatchObject([{ action: 'wait_for', ok: false, error, paced_ms: null }]);
  });

  it('keeps the words of a wait that met a page that did not come, and has only a wait for the page wait for it (F235, F273)', async () => {
    const failed =
      'navigation_failed: the browser could not load https://x.test/: it shows its own error page';
    const timedOut = 'timeout: the page the tab was sent to (https://x.test/) did not answer';
    for (const error of [failed, timedOut]) {
      const { host } = rig();
      const forPage: (boolean | undefined)[] = [];
      const events: FlowEvent[] = [];
      await runFlow(
        {
          actions: [
            { action: 'click', selector: '#a', human: false },
            { action: 'wait_for', selector: '#b', timeout_ms: 300 },
          ],
          capture,
        },
        {
          ...host,
          waitForSelector: (selector, _timeout, page) => {
            forPage.push(page);
            return selector === '#b' ? Promise.reject(new Error(error)) : Promise.resolve();
          },
        },
        (event) => events.push(event),
      );
      expect(events[1]).toMatchObject({ action: 'wait_for', ok: false, error });
      // The click's wait for its element is held by nothing.
      expect(forPage).toEqual([false, true]);
      const byUrl: FlowEvent[] = [];
      await runFlow(
        { actions: [{ action: 'wait_for', url: '**/b', timeout_ms: 300 }], capture },
        { ...host, waitForUrl: () => Promise.reject(new Error(error)) },
        (event) => byUrl.push(event),
      );
      expect(byUrl).toMatchObject([{ action: 'wait_for', ok: false, error }]);
    }
  });

  /** The steps that work on the page the tab shows, or say what it holds (F737). */
  const ON_THE_PAGE: FlowAction[] = [
    { action: 'click', selector: '#a' },
    { action: 'click', selector: '#a', human: false },
    { action: 'hover', selector: '#a' },
    { action: 'type', selector: '#a', text: 'cars' },
    { action: 'press', key: 'Tab' },
    { action: 'press', key: 'Tab', human: false },
    { action: 'scroll', depth: 0.5 },
    { action: 'scroll', depth: 0.5, human: false },
    { action: 'select', selector: '#a', value: 'price' },
    { action: 'assert', selector: '#a' },
    { action: 'assert', text_contains: 'Listing' },
  ];
  const NOT_LOADED =
    'navigation_failed: the browser could not load https://x.test/: it shows its own error page';

  it('does nothing on the browser’s own error page, whatever the step, and says so (F737)', async () => {
    for (const action of ON_THE_PAGE) {
      const { calls, events, host, run } = rig();
      host.failIfNotLoaded = () => Promise.reject(new FlowStepError(NOT_LOADED));
      expect(await run([action, { action: 'scroll', depth: 1 }]), action.action).toBe(false);
      expect(events, JSON.stringify(action)).toMatchObject([{ ok: false, error: NOT_LOADED }]);
      expect(calls, JSON.stringify(action)).toEqual([]);
    }
  });

  it('leaves the steps that see to that page themselves to it, and the captures that report it (F737)', async () => {
    const { host, run } = rig();
    host.failIfNotLoaded = () => Promise.reject(new FlowStepError(NOT_LOADED));
    expect(
      await run([
        { action: 'wait_for', selector: '#a' },
        { action: 'wait_for', url: '**/a' },
        { action: 'wait_for', network_idle: true },
        { action: 'wait_for', ms: 0 },
        { action: 'extract', capture },
        { action: 'screenshot', options: { full_page: false, format: 'png' } },
        { action: 'pdf', options: {} },
        { action: 'back' },
        { action: 'goto', url: 'https://example.org/' },
      ]),
    ).toBe(true);
  });

  it('is not done with a scroll or an assert under which that page came (F737)', async () => {
    for (const action of ON_THE_PAGE) {
      const { events, host, run } = rig();
      let looks = 0;
      host.failIfNotLoaded = () => {
        looks += 1;
        return looks === 1 ? Promise.resolve() : Promise.reject(new FlowStepError(NOT_LOADED));
      };
      const ok = action.action !== 'scroll' && action.action !== 'assert';
      expect(await run([action]), JSON.stringify(action)).toBe(ok);
      expect(events, JSON.stringify(action)).toMatchObject([{ ok, error: ok ? null : NOT_LOADED }]);
    }
  });

  it('says of a step that failed as that page came why it did, and nothing else of one that failed by itself (F737)', async () => {
    for (const said of [NOT_LOADED, null]) {
      const { events, host, run } = rig({ missing: ['#a'] });
      host.notLoaded = () => Promise.resolve(said);
      expect(await run([{ action: 'hover', selector: '#a', timeout_ms: 500 }])).toBe(false);
      expect(events).toMatchObject([
        { ok: false, error: said ?? 'no element matched #a within 500 ms' },
      ]);
    }
    // The address that did not answer in time stays the one to blame.
    const { events, host, run } = rig({ missing: ['#a'] });
    host.unansweredNavigation = () => 'timeout: https://x.test/ did not answer';
    host.notLoaded = () => Promise.resolve(NOT_LOADED);
    await run([{ action: 'hover', selector: '#a', timeout_ms: 500 }]);
    expect(events).toMatchObject([
      {
        error:
          'timeout: https://x.test/ did not answer; the step: no element matched #a within 500 ms',
      },
    ]);
  });

  it('says in its own words that the page went away under a step (F737)', async () => {
    const went = 'the page went away, for another or a reload, while the step was under way';
    for (const raw of [
      'page.evaluate: Execution context was destroyed, most likely because of a navigation',
      'page.evaluate: Cannot find context with specified id',
      'page.evaluate: Inspected target navigated or closed',
    ]) {
      const { events, host, run } = rig();
      host.driver.click = () => Promise.reject(new Error(raw));
      await run([{ action: 'click', selector: '#a', human: false }]);
      host.watchInput = () => Promise.resolve(() => Promise.resolve('a tab lay over the page'));
      await run([{ action: 'click', selector: '#a', human: false }]);
      expect(events.map((event) => (event.type === 'step' ? event.error : null))).toEqual([
        went,
        `${went}; a tab lay over the page`,
      ]);
    }
  });
});

const SEED = '5f1c0e9a7b3d2468ace013579bdf02468ace13579bdf0246813579bdf02468ac';
const seedOf = (number: number) => number.toString(16).padStart(2, '0').repeat(32);

/** One pause a paced flow made: before or after which step, how long, and whether the hand wandered. */
interface Pause {
  readonly step: number;
  readonly ms: number;
  readonly wander: boolean;
}

/**
 * A paced flow with nothing real in it: a persona as the session makes one
 * (its hand, its tempo, the stream of the flow) at a mouse and keyboard
 * that go nowhere, on a clock that only counts, in a context that says
 * which clicks and keys leave the page.
 */
function pacedRig(options: { seed?: string; persona?: string; leaves?: readonly string[] } = {}) {
  const persona = options.persona ?? SEED;
  const seed = options.seed ?? SEED;
  const leaves = new Set(options.leaves ?? []);
  let now = 0;
  const clock: Clock = {
    now: () => now,
    sleep: (ms) => {
      now += Math.max(0, ms);
      return Promise.resolve();
    },
  };
  let pointer = { x: 960, y: 540 };
  /** Positions the mouse was sent to. */
  let moved = 0;
  const nothing = () => Promise.resolve();
  const device: InputDevice = {
    screen: { width: 1920, height: 1080 },
    pointerPosition: () => Promise.resolve(pointer),
    pointerMove: (x, y) => {
      pointer = { x, y };
      moved += 1;
      return Promise.resolve();
    },
    buttonDown: nothing,
    buttonUp: nothing,
    wheelNotch: nothing,
    levelsOf: () => ({ shift: false, altGr: false, onLayout: true, keycode: null, compose: null }),
    prepare: () => Promise.resolve({ characters: [] }),
    unprepare: () => Promise.resolve(),
    keyDown: nothing,
    keyUp: nothing,
    flush: nothing,
    close: nothing,
  };
  const surface: PageSurface = {
    metrics: () =>
      Promise.resolve({
        origin: { x: 0, y: 90 },
        viewport: { width: 1200, height: 800 },
        scrollY: 0,
        scrollHeight: 800,
      }),
    visibleWords: () => Promise.resolve(120),
    boxOf: () => Promise.resolve(null),
    look: seenThere,
    press: () => Promise.resolve(false),
    painted: () => Promise.resolve(true),
  };
  const human = new Human({
    device,
    surface,
    profile: motorProfile(persona),
    tempo: tempo(persona),
    random: new SeededRandom(persona, `behavior:${seed}`),
    clock,
  });
  const events: FlowEvent[] = [];
  const pauses: Pause[] = [];
  const calls: string[] = [];
  /** When each click of the persona began, on the clock of the rig. */
  const clicks: number[] = [];
  /** What was last done to the page. */
  let acted = '';
  const dwell = human.dwell.bind(human);
  human.dwell = (ms, how) => {
    pauses.push({ step: events.length, ms, wander: how.wander });
    return dwell(ms, how);
  };
  const click = human.click.bind(human);
  human.click = (selector, until) => {
    acted = selector;
    calls.push(`human.click ${selector}`);
    clicks.push(now);
    return click(selector, until);
  };
  const chord = human.chord.bind(human);
  human.chord = (modifiers, key) => {
    acted = key;
    calls.push(`human.chord ${[...modifiers, key].join('+')}`);
    return chord(modifiers, key);
  };
  const act = (what: string, target: string) => {
    acted = target;
    calls.push(`${what} ${target}`);
    return Promise.resolve();
  };
  const base = rig().host;
  const host: FlowHost = {
    ...base,
    human: () => Promise.resolve(human),
    goto: (url) => act('goto', url),
    back: async (_timeout, by) => {
      // By the keys when the step is the persona's, else by the driver.
      await (by === undefined ? act('back', 'history') : by(() => undefined));
    },
    mark: (): PageMark => ({ response: null, address: `https://example.org/${acted}` }),
    waitForNavigation: (_since, timeout) => {
      calls.push(`waitForNavigation ${timeout}`);
      const left = leaves.has(acted);
      if (!left) {
        // Nothing came: the whole watch went by.
        now += timeout;
      }
      return Promise.resolve(left);
    },
    driver: {
      ...base.driver,
      click: (selector) => act('driver.click', selector),
      press: (key) => act('driver.press', key),
    },
  };
  const run = (actions: FlowAction[], pace: FlowPace | null, timeout = 100_000_000) =>
    runFlow(
      {
        actions,
        capture,
        timeout_ms: timeout,
        behavior: { seed, ...(pace === null ? {} : { pace }) },
      },
      host,
      (event) => events.push(event),
      () => now,
    );
  const steps = () => events.filter((event) => event.type === 'step');
  return {
    run,
    events,
    steps,
    pauses,
    calls,
    clicks,
    human,
    elapsed: () => now,
    moved: () => moved,
  };
}

const sorted = (values: readonly number[]) => [...values].sort((a, b) => a - b);
const quantile = (values: readonly number[], share: number) =>
  sorted(values)[Math.floor(values.length * share)] ?? Number.NaN;
const page = (name: string): FlowAction => ({
  action: 'goto',
  url: `https://example.org/${name}`,
});

describe('a flow that asks before it acts (F388)', () => {
  it('does not ask for a step whose element never shows (F527)', async () => {
    for (const action of [
      { action: 'click', selector: '#later' },
      { action: 'type', selector: '#later', text: 'lamp' },
      { action: 'select', selector: '#later', value: 'price' },
    ] satisfies FlowAction[]) {
      const { ok, calls, error } = await asked(
        [action],
        () => Promise.resolve(),
        rig({ unshown: '#later' }),
      );
      expect([ok, error]).toEqual([false, '#later is in the page but not shown']);
      expect(calls).toEqual([`waitForSelector #later ${DEFAULT_STEP_TIMEOUT_MS}`]);
    }
  });

  const yes: AskToAct = () => Promise.resolve();
  const never: AskToAct = () => new Promise(() => undefined);

  it.each([
    [{ action: 'click', selector: '#a' }, 'human.click #a'],
    [{ action: 'type', selector: '#a', text: 'x' }, 'human.click #a'],
    [{ action: 'press', key: 'Enter' }, 'human.press Enter'],
    [{ action: 'select', selector: '#a', value: 'v' }, 'human.click #a'],
    [{ action: 'click', selector: '#a', human: false }, 'driver.click #a'],
    [{ action: 'type', selector: '#a', text: 'x', human: false }, 'driver.fill #a x'],
    [{ action: 'press', key: 'Enter', human: false }, 'driver.press Enter'],
    [{ action: 'select', selector: '#a', value: 'v', human: false }, 'driver.select #a v'],
  ] as [FlowAction, string][])(
    'asks right before the first input of %o, once',
    async (action, input) => {
      const bench = rig();
      bench.host.heeded = () => {
        bench.calls.push('heeded');
        return Promise.resolve();
      };
      const { ok, calls } = await asked([action, action], yes, bench);
      expect(ok).toBe(true);
      const at = calls.indexOf('ask 0');
      expect(calls[at - 1]).toBe('heeded');
      expect(calls[at + 1]).toMatch(new RegExp(`^${input}( \\d+)?$`));
      expect(calls.slice(0, at).filter((call) => /^(human|driver)\./.test(call))).toEqual([]);
      expect(calls.filter((call) => call.startsWith('ask'))).toEqual(['ask 0']);
    },
  );

  it('does not ask for what a visit does by itself, by hand or by the driver', async () => {
    const steps: FlowAction[] = [
      { action: 'goto', url: 'https://example.org/' },
      { action: 'wait_for', selector: '#a' },
      { action: 'extract', capture },
      { action: 'screenshot', options: { full_page: false, format: 'png' } },
      { action: 'pdf', options: {} },
      { action: 'assert', selector: '#a' },
      ...[true, false].flatMap((human): FlowAction[] => [
        { action: 'hover', selector: '#a', human },
        { action: 'scroll', depth: 0.5, human },
        { action: 'back', human },
      ]),
    ];
    const { ok, calls } = await asked(steps, never);
    expect(ok).toBe(true);
    expect(calls.filter((call) => call.startsWith('ask'))).toEqual([]);
  });

  it.each([
    ['whose element never came', { action: 'click', selector: '#a' }, { missing: ['#a'] }],
    ['on what is no select', { action: 'select', selector: '#a', value: 'v' }, { select: null }],
    [
      'for an option there is not',
      { action: 'select', selector: '#a', value: 'v' },
      { select: { is: 'missing' } },
    ],
  ] as [string, FlowAction, Parameters<typeof rig>[0]][])(
    'does not ask for a step %s',
    async (_what, action, options) => {
      const { ok, calls } = await asked([action], yes, rig(options));
      expect(ok).toBe(false);
      expect(calls.filter((call) => call.startsWith('ask'))).toEqual([]);
    },
  );

  it.each([
    ['disabled', { is: 'disabled' }, 'the option with the value "v" of #a is disabled'],
    ['hidden', { is: 'hidden' }, 'the option with the value "v" of #a is hidden'],
  ] as const)('presses nothing for an option that is %s (F528)', async (_what, select, why) => {
    const { ok, calls, error } = await asked(
      [{ action: 'select', selector: '#a', value: 'v' }],
      yes,
      rig({ select }),
    );
    expect([ok, error]).toEqual([false, why]);
    expect(calls.filter((call) => /^(ask|human\.(click|press))/.test(call))).toEqual([]);
  });

  it('types nothing where the page takes no text, once the step’s time is over (F529)', async () => {
    const step = { action: 'type', selector: '#a', text: 'x', timeout_ms: 700 } as const;
    for (const [at, why] of [
      ['input#a', '#a takes no text: <input#a> has the keys'],
      ['', '#a takes no text'],
    ] as const) {
      const locked = rig({ places: [{ takes: false, at, dated: false, filled: false }] });
      const { ok, calls, error } = await asked([step], yes, locked);
      expect([ok, error]).toEqual([false, why]);
      expect(calls.filter((call) => call.startsWith('human.type'))).toEqual([]);
    }
    // One the page opens for writing a moment after the click.
    const places = [false, false, true].map((takes) => ({
      takes,
      at: 'input#a',
      dated: false,
      filled: false,
    }));
    const { ok, calls } = await asked([step], yes, rig({ places }));
    expect(ok).toBe(true);
    expect(calls).toContain('human.type x');
  });

  it('types over what a field holds, and beside nothing (F529)', async () => {
    const keysOf = async (
      text: string,
      filled: boolean,
      selects = true,
      shortcutKey: ShortcutKey = 'Control',
    ) => {
      const places = [{ takes: true, at: 'input#a', dated: false, filled }];
      const step = { action: 'type', selector: '#a', text } as const;
      const { calls, error } = await asked([step], yes, rig({ places, selects, shortcutKey }));
      return [error, ...calls.filter((call) => /^human\.(chord|press|type)/.test(call))];
    };
    expect(await keysOf('x', true)).toEqual([null, 'human.chord Control a', 'human.type x']);
    expect(await keysOf('', true)).toEqual([
      null,
      'human.chord Control a',
      'human.press Backspace',
    ]);
    expect(await keysOf('x', false)).toEqual([null, 'human.type x']);
    // On a Mac.
    expect(await keysOf('x', true, true, 'Meta')).toEqual([
      null,
      'human.chord Meta a',
      'human.type x',
    ]);
    expect(await keysOf('x', true, false)).toEqual([
      'the page does not let the text that is in #a already be selected',
      'human.chord Control a',
    ]);
  });

  it('has the driver press the key of the persona\u2019s system for `ControlOrMeta` (F529)', async () => {
    const pressed = async (key: string, shortcutKey: ShortcutKey) => {
      const step = { action: 'press', key, human: false } as const;
      const { calls } = await asked([step], yes, rig({ shortcutKey }));
      return calls.filter((call) => call.startsWith('driver.press'));
    };
    expect(await pressed('ControlOrMeta+A', 'Meta')).toEqual(['driver.press Meta+A']);
    expect(await pressed('Shift+ControlOrMeta+A', 'Meta')).toEqual(['driver.press Shift+Meta+A']);
    expect(await pressed('Control+A', 'Meta')).toEqual(['driver.press Control+A']);
    expect(await pressed('ControlOrMeta+A', 'Control')).toEqual(['driver.press ControlOrMeta+A']);
  });

  it('fails a date the field did not take (F544)', async () => {
    const step = { action: 'type', selector: '#on', text: '12052027' } as const;
    const { ok, error } = await asked([step], yes, rig({ dateTaken: false }));
    expect(ok).toBe(false);
    expect(error).toContain('#on does not hold the text');
    // The text stays out of the error.
    expect(error).not.toContain('2027');
    expect((await asked([step], yes, rig({ dateTaken: true }))).ok).toBe(true);
  });

  it('shuts the window a field opened before it goes on, and not before a key of the flow’s (F544)', async () => {
    const steps: FlowAction[] = [
      { action: 'press', key: 'Enter' },
      { action: 'click', selector: '#a' },
      { action: 'hover', selector: '#a' },
    ];
    const { calls } = await asked(steps, yes, rig({ pickers: 1 }));
    expect(calls.filter((call) => call.startsWith('human'))).toEqual([
      'human.press Enter',
      'human.shutPicker',
      'human.click #a',
      'human.hover #a',
    ]);
  });

  it('fails keys the browser was not there to hear any more (F541)', async () => {
    const ended = 'browser_ended: the browser ended before the flow was done';
    for (const step of [
      { action: 'type', selector: '#a', text: 'x' },
      { action: 'press', key: 'Enter' },
    ] as const) {
      const { ok, error } = await asked([step], yes, rig({ ended }));
      expect([step.action, ok, error]).toEqual([step.action, false, ended]);
    }
  });

  it('leaves a step that was done as its tab went as it is, and fails the next (F632)', async () => {
    const gone = 'tab_closed: the tab closed before the flow was done';
    const click = { action: 'click', selector: '#a' } as const;
    const stepsOf = async (first: FlowAction, goes: 'before' | 'as it is put in front') => {
      const { host, events, run } = rig();
      let closed = false;
      let fronts = 0;
      host.tabGone = () => Promise.resolve(closed ? gone : null);
      host.waitForNavigation = () => {
        closed = goes === 'before';
        return Promise.resolve(false);
      };
      host.driver.fill = () => {
        closed = goes === 'before';
        return Promise.resolve();
      };
      host.keepFront = () => {
        fronts += 1;
        // The first is before the step.
        closed ||= fronts > 1;
        return closed ? Promise.reject(new Error('the page is closed')) : Promise.resolve(0);
      };
      expect(await run([first, click])).toBe(false);
      const steps = events.map((event) =>
        event.type === 'step' ? [event.action, event.ok, event.error] : [],
      );
      return { steps, fronts };
    };
    for (const step of [
      click,
      { action: 'press', key: 'Enter' },
      { action: 'type', selector: '#a', text: 'x', human: false },
    ] as const) {
      const steps = [
        [step.action, true, null],
        ['click', false, gone],
      ];
      // Nothing is put in front of anything once it is gone, but for the next step.
      expect(await stepsOf(step, 'before')).toEqual({ steps, fronts: 2 });
      expect(await stepsOf(step, 'as it is put in front')).toEqual({ steps, fronts: 3 });
    }
    // Of a text typed by hand some may not have been heard.
    const typed = await stepsOf(
      { action: 'type', selector: '#a', text: 'x' },
      'as it is put in front',
    );
    expect(typed.steps).toEqual([['type', false, gone]]);
  });

  it('fails a step whose page is not put in front though its tab is there (F632)', async () => {
    const { host, events, run } = rig();
    let fronts = 0;
    host.tabGone = () => Promise.resolve(null);
    host.keepFront = () => {
      fronts += 1;
      return fronts > 1 ? Promise.reject(new Error('it stays in front')) : Promise.resolve(0);
    };
    expect(await run([{ action: 'click', selector: '#a' }])).toBe(false);
    expect(events[0]).toMatchObject({ ok: false, error: 'it stays in front' });
  });

  it('clicks the option itself in a list that is open on the page (F528)', async () => {
    const { ok, calls } = await asked(
      [{ action: 'select', selector: '#a', value: 'v' }],
      yes,
      rig({ select: { open: true } }),
    );
    expect(ok).toBe(true);
    expect(calls.filter((call) => /^human\.(click|press)/.test(call))).toEqual([
      'human.click #s > option',
    ]);
  });

  it('fails a select that has another option after the choice (F528)', async () => {
    const { ok, error } = await asked(
      [{ action: 'select', selector: '#a', value: 'v' }],
      yes,
      rig({ other: 'w' }),
    );
    expect([ok, error]).toEqual([
      false,
      '#a did not take the option with the value "v": it has "w"',
    ]);
  });

  it('sends nothing and says so when it is not let act in the time of its step', async () => {
    let gaveUp: AbortSignal | undefined;
    const bench = rig();
    // The page the tab was sent to did not come either: that is not why.
    bench.host.unansweredNavigation = () => 'timeout: https://example.org/ did not answer';
    const { ok, calls, error } = await asked(
      [{ action: 'click', selector: '#a', timeout_ms: 100 }],
      (_index, signal) => {
        gaveUp = signal;
        return new Promise(() => undefined);
      },
      bench,
    );
    expect(ok).toBe(false);
    expect(error).toMatch(/^flow_not_permitted: /);
    // An answer that comes now finds nobody waiting.
    expect(gaveUp?.aborted).toBe(true);
    expect(calls.filter((call) => /^(human|driver)\./.test(call))).toEqual([]);
  });

  it('waits ten seconds at most, however long its step may take', async () => {
    vi.useFakeTimers();
    try {
      const flow = asked([{ action: 'press', key: 'Enter', timeout_ms: 60_000 }], never);
      let over = false;
      void flow.then(() => (over = true));
      await vi.advanceTimersByTimeAsync(PERMIT_WAIT_MS - 1);
      expect(over).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      expect((await flow).error).toMatch(/^flow_not_permitted: /);
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    ['just before the ten seconds end', PERMIT_WAIT_MS - 1, true],
    ['just as the ten seconds end', PERMIT_WAIT_MS, false],
  ])('acts or has given up, never both, on a permit that comes %s', async (_when, ms, acts) => {
    vi.useFakeTimers();
    try {
      // As the server answers: whichever comes first is said, and stays.
      let taken: boolean | null = null;
      const ask: AskToAct = (_index, gaveUp) =>
        new Promise((resolve) => {
          gaveUp.addEventListener('abort', () => {
            taken ??= false;
          });
          // Set after the flow set its own clock, as a request comes.
          queueMicrotask(() => {
            setTimeout(() => {
              taken ??= true;
              if (taken) {
                resolve();
              }
            }, ms);
          });
        });
      const flow = asked([{ action: 'press', key: 'Enter', timeout_ms: 60_000 }], ask);
      await vi.advanceTimersByTimeAsync(PERMIT_WAIT_MS + 1);
      const { ok, calls } = await flow;
      expect({ taken, ok }).toEqual({ taken: acts, ok: acts });
      expect(calls.includes('human.press Enter')).toBe(acts);
    } finally {
      vi.useRealTimers();
    }
  });

  it('does not ask for a caller that hung up while the element was waited for', async () => {
    const caller = new AbortController();
    const bench = rig();
    const human = await bench.host.human();
    bench.host.human = () => {
      caller.abort();
      return Promise.resolve(human);
    };
    const step: FlowAction = { action: 'click', selector: '#a' };
    const { ok, calls } = await asked([step], yes, bench, caller.signal);
    expect(ok).toBe(false);
    expect(calls.filter((call) => /^(ask|human)/.test(call))).toEqual([]);
  });

  it('waits no longer once its caller hung up', async () => {
    const caller = new AbortController();
    const { ok, calls } = await asked(
      [{ action: 'press', key: 'Enter' }],
      () => {
        caller.abort();
        return new Promise(() => undefined);
      },
      rig(),
      caller.signal,
    );
    expect(ok).toBe(false);
    expect(calls).toEqual(['ask 0']);
  });
});

describe('a type step whose budget runs out', () => {
  it('stops at its next key, lets every key up and gives the lent keys back before the flow returns', async () => {
    // A type step longer than its budget kept typing after the flow had
    // returned: into the next request's tab, and over a retry's keys.
    const log: string[] = [];
    const note = (entry: string) => {
      log.push(entry);
      return Promise.resolve();
    };
    const device: InputDevice = {
      screen: { width: 1920, height: 1080 },
      pointerPosition: () => Promise.resolve({ x: 960, y: 540 }),
      pointerMove: () => Promise.resolve(),
      buttonDown: () => Promise.resolve(),
      buttonUp: () => Promise.resolve(),
      wheelNotch: () => Promise.resolve(),
      levelsOf: () => ({
        shift: false,
        altGr: false,
        onLayout: true,
        keycode: null,
        compose: null,
      }),
      prepare: () => note('prepare').then(() => ({ characters: [] })),
      unprepare: () => note('unprepare'),
      keyDown: (key) => note(`down ${key}`),
      keyUp: (key) => note(`up ${key}`),
      flush: () => Promise.resolve(),
      close: () => Promise.resolve(),
    };
    const surface: PageSurface = {
      metrics: () =>
        Promise.resolve({
          origin: { x: 0, y: 90 },
          viewport: { width: 1200, height: 800 },
          scrollY: 0,
          scrollHeight: 800,
        }),
      visibleWords: () => Promise.resolve(120),
      boxOf: () => Promise.resolve(null),
      look: seenThere,
      press: () => Promise.resolve(false),
      painted: () => Promise.resolve(true),
    };
    const human = new Human({
      device,
      surface,
      profile: motorProfile(SEED),
      tempo: tempo(SEED),
      random: new SeededRandom(SEED, 'behavior:stopped'),
      clock: systemClock,
    });
    // The click before typing is not what is measured here.
    human.click = () => Promise.resolve(0);
    const host: FlowHost = { ...rig().host, human: () => Promise.resolve(human) };
    const events: FlowEvent[] = [];
    const text = `${'a'.repeat(40)}z`;
    const started = Date.now();
    const outcome = await runFlow(
      {
        actions: [
          { action: 'type', selector: '#q', text, timeout_ms: 400 },
          { action: 'extract', capture },
        ],
        capture,
      },
      host,
      (event) => events.push(event),
    );
    const took = Date.now() - started;
    expect(outcome.ok).toBe(false);
    expect(events).toMatchObject([
      { type: 'step', action: 'type', ok: false, error: 'type did not finish within 400 ms' },
    ]);
    // Stopped part of the way, every key up, the lent keys given back: all
    // before the flow returned, and nothing after.
    expect(log).not.toContain('down z');
    const downs = log.filter((entry) => entry.startsWith('down ')).length;
    expect(downs).toBeGreaterThan(0);
    expect(log.filter((entry) => entry.startsWith('up ')).length).toBe(downs);
    expect(log.at(-1)).toBe('unprepare');
    expect(took).toBeLessThan(400 + 250 + 1000);
    const atReturn = log.length;
    await new Promise((resolve) => setTimeout(resolve, 700));
    expect(log.length).toBe(atReturn);
  });

  it('writes down a step that outlived the grace, and types nothing once the hand gets there', async () => {
    // The hand still reaching its field (a reveal two screens down) when
    // budget and grace are over: the flow goes on without it, and when the
    // click ends nothing is typed, so no lent key of a retry is touched.
    const calls: string[] = [];
    const warnings: [Record<string, unknown>, string][] = [];
    const human = {
      shows: () => Promise.resolve(),
      click: async () => {
        calls.push('click');
        await new Promise((resolve) => setTimeout(resolve, 1900));
        calls.push('clicked');
      },
      type: () => {
        calls.push('type');
        return Promise.resolve();
      },
    } as unknown as Human;
    const host: FlowHost = {
      ...rig().host,
      human: () => Promise.resolve(human),
      log: { ...silentLog, warn: (fields, message) => warnings.push([fields, message]) },
    };
    const events: FlowEvent[] = [];
    const started = Date.now();
    const outcome = await runFlow(
      { actions: [{ action: 'type', selector: '#q', text: 'Hallo', timeout_ms: 300 }], capture },
      host,
      (event) => events.push(event),
    );
    const took = Date.now() - started;
    expect(outcome.ok).toBe(false);
    expect(events).toMatchObject([{ error: 'type did not finish within 300 ms' }]);
    // Budget, grace and the second given to stop: about 1.55 s, not the click's 1.9 s.
    expect(took).toBeGreaterThanOrEqual(300 + 250 + 1000 - 20);
    expect(took).toBeLessThan(1900);
    expect(warnings).toEqual([
      [
        { step: 'type', budget_ms: 300, grace_ms: 1000 },
        'a step whose budget ran out had not stopped after the grace; its input is revoked and the flow goes on without it',
      ],
    ]);
    await new Promise((resolve) => setTimeout(resolve, 700));
    expect(calls).toEqual(['click', 'clicked']);
  });
});

/** A device that writes down every act it was asked for, and when. */
function recordingDevice(): { acts: { at: number; act: string }[]; device: InputDevice } {
  const acts: { at: number; act: string }[] = [];
  const note = (act: string) => {
    acts.push({ at: Date.now(), act });
    return Promise.resolve();
  };
  const device: InputDevice = {
    screen: { width: 1920, height: 1080 },
    pointerPosition: () => Promise.resolve({ x: 960, y: 540 }),
    pointerMove: () => note('move'),
    buttonDown: (button) => note(`button down ${button}`),
    buttonUp: (button) => note(`button up ${button}`),
    wheelNotch: (direction) => note(`wheel ${direction}`),
    levelsOf: () => ({ shift: false, altGr: false, onLayout: true, keycode: null, compose: null }),
    prepare: () => note('prepare').then(() => ({ characters: [] })),
    unprepare: () => note('unprepare'),
    keyDown: (key) => note(`key down ${key}`),
    keyUp: (key) => note(`key up ${key}`),
    flush: () => Promise.resolve(),
    close: () => Promise.resolve(),
  };
  return { acts, device };
}

const stillSurface: PageSurface = {
  metrics: () =>
    Promise.resolve({
      origin: { x: 0, y: 90 },
      viewport: { width: 1200, height: 800 },
      scrollY: 0,
      scrollHeight: 800,
    }),
  visibleWords: () => Promise.resolve(120),
  boxOf: () => Promise.resolve(null),
  look: seenThere,
  press: () => Promise.resolve(false),
  painted: () => Promise.resolve(true),
};

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

describe('the input of a step whose budget ran out (QA round four, input-01)', () => {
  it('stops a select over a long list before its next key, the Enter included, and presses nothing once the flow returned', async () => {
    // A human select of option 150 of 300 with a short budget pressed its
    // arrows on after the flow returned, into the next request's tab, and
    // its Enter submitted that page's form.
    const { acts, device } = recordingDevice();
    const human = new Human({
      device: new GatedInput(device),
      surface: stillSurface,
      profile: motorProfile(SEED),
      tempo: tempo(SEED),
      random: new SeededRandom(SEED, 'behavior:select'),
      clock: systemClock,
    });
    const host: FlowHost = {
      ...rig({ select: { steps: 300 } }).host,
      human: () => Promise.resolve(human),
    };
    const events: FlowEvent[] = [];
    const started = Date.now();
    const outcome = await runFlow(
      {
        actions: [{ action: 'select', selector: '#s', value: 'option 150', timeout_ms: 2500 }],
        capture,
      },
      host,
      (event) => events.push(event),
    );
    const returned = Date.now();
    expect(outcome.ok).toBe(false);
    // Stopped before its next key once told to: well within the second the
    // step is given to stop (a key is a few hundredths of a second).
    expect(returned - started).toBeLessThan(2500 + 250 + 600);
    expect(events).toMatchObject([
      { action: 'select', ok: false, error: 'select did not finish within 2500 ms' },
    ]);
    const keys = acts.filter((entry) => entry.act.startsWith('key '));
    expect(keys.filter((entry) => entry.act === 'key down ArrowDown').length).toBeLessThan(300);
    expect(keys.map((entry) => entry.act)).not.toContain('key down Enter');
    // Every key that went down came up, before the flow returned.
    expect(keys.filter((entry) => entry.act.startsWith('key down')).length).toBe(
      keys.filter((entry) => entry.act.startsWith('key up')).length,
    );
    await wait(1500);
    expect(acts.filter((entry) => entry.at > returned)).toEqual([]);
  }, 15_000);

  it('lets no move, wheel, button or key of work that ignores its signal reach the display once the grace is over', async () => {
    // Work that does not watch its signal at every act (a hand still on its
    // way, a scroll that goes on): its grant is revoked when the grace
    // ends, and whatever it does then never acts.
    const { acts, device } = recordingDevice();
    const gated = new GatedInput(device);
    const refused: string[] = [];
    const stubborn = async (what: string, act: () => Promise<void>) => {
      for (;;) {
        try {
          await act();
        } catch (thrown) {
          refused.push(`${what}: ${(thrown as Error).name}`);
          throw thrown;
        }
        await wait(25);
      }
    };
    const human = {
      shows: () => Promise.resolve(),
      hover: () => stubborn('move', () => gated.pointerMove(10, 10)),
      scrollTo: () => stubborn('wheel', () => gated.wheelNotch('down')),
      // A key held down past the end, and a button whose release comes late.
      press: async (key: string) => {
        await gated.keyDown(key);
        await new Promise(() => undefined);
      },
      click: async () => {
        await gated.buttonDown('left');
        await wait(1700);
        await gated.buttonUp('left');
        await stubborn('move after the click', () => gated.pointerMove(20, 20));
      },
    } as unknown as Human;
    const host: FlowHost = { ...rig().host, human: () => Promise.resolve(human) };
    const steps: FlowAction[] = [
      { action: 'hover', selector: '#a', timeout_ms: 200 },
      { action: 'scroll', depth: 1, timeout_ms: 200 },
      { action: 'press', key: 'Enter', timeout_ms: 200 },
      { action: 'click', selector: '#a', timeout_ms: 200 },
    ];
    for (const step of steps) {
      const before = acts.length;
      const started = Date.now();
      const events: FlowEvent[] = [];
      const outcome = await runFlow({ actions: [step], capture }, host, (event) =>
        events.push(event),
      );
      const returned = Date.now();
      expect(outcome.ok, step.action).toBe(false);
      expect(events[0], step.action).toMatchObject({
        type: 'step',
        error: `${step.action} did not finish within 200 ms`,
      });
      expect(returned - started, step.action).toBeLessThan(200 + 250 + 1000 + 300);
      const during = acts.slice(before).map((entry) => entry.act);
      expect(during.length, step.action).toBeGreaterThan(0);
      if (step.action === 'press') {
        // Let up at the revocation, before the flow returned.
        expect(during.slice(-1), step.action).toEqual(['key up Enter']);
      }
      if (step.action === 'click') {
        expect(during.slice(-1), step.action).toEqual(['button up left']);
      }
      // The next request's work under a grant of its own acts as before.
      await withInputGrant(new InputGrant(), () => gated.pointerMove(1, 1));
      expect(acts.at(-1)?.act, step.action).toBe('move');
      const next = acts.length;
      await wait(step.action === 'click' ? 1900 : 300);
      // Nothing of the step after the flow returned: not its late button
      // up, not a move, a notch or a key.
      expect(acts.slice(next), step.action).toEqual([]);
    }
    expect(refused).toEqual([
      'move: InputRevoked',
      'wheel: InputRevoked',
      'move after the click: InputRevoked',
    ]);
  }, 30_000);
});

describe('a flow that paces itself', () => {
  it('asks for no pause, no draw and no watch of the driver when it has no pace', async () => {
    const { calls, events, outcome } = rig();
    expect(
      await outcome([
        page('a'),
        { action: 'click', selector: '#a' },
        { action: 'click', selector: '#b', human: false },
        { action: 'press', key: 'Enter', human: false },
        { action: 'back' },
        { action: 'back', human: false },
        { action: 'extract', capture },
      ]),
    ).toEqual({ ok: true, dwellMs: 0 });
    expect(calls.filter((call) => /dwell|draw/i.test(call))).toEqual([]);
    // What the driver clicks and presses is not watched: nothing depends on
    // where it led. Going back is the host's to watch, whoever went.
    expect(calls.filter((call) => call.startsWith('waitForNavigation'))).toEqual([
      `waitForNavigation ${NAVIGATION_WATCH_MS}`,
    ]);
    expect(calls.filter((call) => /^back|goBack/.test(call))).toEqual([
      'human.goBack Control',
      `back ${DEFAULT_STEP_TIMEOUT_MS}`,
      `back ${DEFAULT_STEP_TIMEOUT_MS}`,
    ]);
    expect(events).toHaveLength(7);
    expect(events.every((event) => event.type === 'step' && event.paced_ms === null)).toBe(true);
  });

  it('dwells on every page it arrives on, thinks before acting on one it is on, and never delays a read', async () => {
    const { run, steps, pauses, calls } = pacedRig({
      leaves: ['#leave', 'Enter', 'ArrowLeft', '#driver-leave'],
    });
    const outcome = await run(
      [
        page('a'), // 0: arrives
        { action: 'extract', capture }, // 1
        { action: 'click', selector: '#stay' }, // 2: follows a read
        { action: 'click', selector: '#leave' }, // 3: follows an action, and arrives
        { action: 'hover', selector: '#menu' }, // 4: follows a dwell
        { action: 'type', selector: '#q', text: 'used cars' }, // 5
        { action: 'press', key: 'Enter' }, // 6: arrives
        { action: 'wait_for', ms: 0 }, // 7
        { action: 'assert', text_contains: 'page 2' }, // 8
        { action: 'back' }, // 9: follows reads, and arrives
        { action: 'back', human: false }, // 10: arrives
        { action: 'click', selector: '#driver-leave', human: false }, // 11: arrives
        { action: 'click', selector: '#driver-stay', human: false }, // 12
        { action: 'screenshot', options: { full_page: false, format: 'png' } }, // 13
        { action: 'pdf', options: {} }, // 14
        page('b'), // 15: follows reads, and arrives
        { action: 'press', key: 'Tab', human: false }, // 16: follows a dwell
      ],
      { dwell_ms: 4000, min_dwell_ms: 1500 },
    );
    expect(steps().filter((step) => !step.ok)).toEqual([]);
    expect(pauses.map((pause) => `${pause.step}:${pause.wander ? 'dwell' : 'think'}`)).toEqual([
      '0:dwell',
      '2:think',
      '3:think',
      '3:dwell',
      '5:think',
      '6:think',
      '6:dwell',
      '9:think',
      '9:dwell',
      '10:dwell',
      '11:dwell',
      '15:think',
      '15:dwell',
    ]);
    const [shortest, longest] = HUMAN_BOUNDS.thinkingMs;
    for (const pause of pauses) {
      if (pause.wander) {
        expect(pause.ms).toBeGreaterThanOrEqual(1500);
      } else {
        expect(pause.ms).toBeGreaterThanOrEqual(shortest);
        expect(pause.ms).toBeLessThanOrEqual(longest);
      }
    }
    // Every step says how much of its time was pacing; a step that reads says none.
    for (const step of steps()) {
      const planned = pauses
        .filter((pause) => pause.step === step.index)
        .reduce((sum, pause) => sum + pause.ms, 0);
      expect(step.paced_ms, `step ${step.index}`).toBeGreaterThanOrEqual(planned);
      expect(step.paced_ms, `step ${step.index}`).toBeLessThan(planned + 50);
      expect(step.duration_ms).toBeGreaterThanOrEqual(step.paced_ms ?? Number.NaN);
    }
    expect(
      steps()
        .filter((step) =>
          ['extract', 'wait_for', 'assert', 'screenshot', 'pdf'].includes(step.action),
        )
        .map((step) => step.paced_ms),
    ).toEqual([0, 0, 0, 0, 0]);
    const dwelled = pauses
      .filter((pause) => pause.wander)
      .reduce((sum, pause) => sum + pause.ms, 0);
    expect(outcome).toEqual({ ok: true, dwellMs: dwelled });
    // A click and a key are still watched for a navigation, the driver's
    // too now: the dwell depends on where they led.
    expect(
      calls.filter((call) => call === `waitForNavigation ${NAVIGATION_WATCH_MS}`),
    ).toHaveLength(6);
    // Going back is watched by the host, by the keys as by the driver.
    expect(calls.filter((call) => /^back |ArrowLeft/.test(call))).toEqual([
      'human.chord Alt+ArrowLeft',
      'back history',
    ]);
    expect(calls.slice(-2)).toEqual([
      'driver.press Tab',
      `waitForNavigation ${NAVIGATION_WATCH_MS}`,
    ]);
  });

  it('lets the hand rest through every dwell when the pace says wander: false', async () => {
    // Dwells longer than the longest an idle hand rests before it wanders.
    const pace: FlowPace = { dwell_ms: 20_000, min_dwell_ms: 15_000 };
    const pages = [page('a'), page('b'), page('c')];
    const dwelling = async (wander: boolean | undefined) => {
      const { run, pauses, human, moved } = pacedRig({ seed: seedOf(5) });
      const outcome = await run(pages, wander === undefined ? pace : { ...pace, wander });
      expect(outcome.ok).toBe(true);
      // One dwell per page arrived on; nothing else was paused for.
      expect(pauses.map((pause) => pause.step)).toEqual([0, 1, 2]);
      for (const pause of pauses) {
        expect(pause.ms).toBeGreaterThanOrEqual(15_000);
      }
      return { pauses, wanders: human.counts.wanders, moved: moved() };
    };
    const resting = await dwelling(false);
    expect(resting.pauses.every((pause) => !pause.wander)).toBe(true);
    // No wander path was played: the mouse was sent nowhere.
    expect(resting).toMatchObject({ wanders: 0, moved: 0 });
    // Absent and true are the same: the idle hand wanders.
    for (const wander of [undefined, true]) {
      const wandering = await dwelling(wander);
      expect(wandering.pauses.every((pause) => pause.wander)).toBe(true);
      expect(wandering.wanders, String(wander)).toBeGreaterThan(0);
      expect(wandering.moved, String(wander)).toBeGreaterThan(0);
    }
  });

  it('thinks before an action as it did when the hand rests through the dwells', async () => {
    const actions: FlowAction[] = [
      page('a'),
      { action: 'extract', capture },
      { action: 'click', selector: '#stay' },
      { action: 'click', selector: '#stay' },
    ];
    const { run, pauses } = pacedRig({ seed: seedOf(6) });
    expect((await run(actions, { dwell_ms: 4000, wander: false })).ok).toBe(true);
    // The dwell on the page arrived on, then a thinking time before each click,
    // the hand still all along.
    expect(pauses.map((pause) => [pause.step, pause.wander])).toEqual([
      [0, false],
      [2, false],
      [3, false],
    ]);
    const [shortest, longest] = HUMAN_BOUNDS.thinkingMs;
    for (const pause of pauses.slice(1)) {
      expect(pause.ms).toBeGreaterThanOrEqual(shortest);
      expect(pause.ms).toBeLessThanOrEqual(longest);
    }
  });

  it('draws every dwell around the median it was given, twice the median at most nineteen times in twenty', async () => {
    const dwells: number[] = [];
    for (const seed of [1, 2, 3, 4].map(seedOf)) {
      const { run, pauses } = pacedRig({ seed });
      const pages = Array.from({ length: 100 }, (_unused, index) => page(String(index)));
      expect((await run(pages, { dwell_ms: 4000 })).ok).toBe(true);
      // One page after the other: nothing but dwells.
      expect(pauses.every((pause) => pause.wander)).toBe(true);
      dwells.push(...pauses.map((pause) => pause.ms));
    }
    expect(dwells).toHaveLength(400);
    expect(Math.abs(quantile(dwells, 0.5) - 4000) / 4000).toBeLessThan(0.08);
    expect(quantile(dwells, 0.95)).toBeGreaterThan(6400);
    expect(quantile(dwells, 0.95)).toBeLessThan(10_000);
    // A distribution, not a number: hardly two dwells are the same.
    expect(new Set(dwells).size).toBeGreaterThan(350);
  });

  it('never dwells below the floor, and piles nothing up at it', async () => {
    const dwellsOf = async (pace: FlowPace) => {
      const all: number[] = [];
      for (const seed of [1, 2, 3, 4].map(seedOf)) {
        const { run, pauses } = pacedRig({ seed });
        await run(
          Array.from({ length: 100 }, (_unused, index) => page(String(index))),
          pace,
        );
        all.push(...pauses.map((pause) => pause.ms));
      }
      return all;
    };
    // Without a floor one dwell in eight is below 2.5 s.
    const free = await dwellsOf({ dwell_ms: 4000 });
    expect(free.filter((ms) => ms < 2500).length).toBeGreaterThan(20);
    const floored = await dwellsOf({ dwell_ms: 4000, min_dwell_ms: 2500 });
    expect(floored).toHaveLength(400);
    expect(Math.min(...floored)).toBeGreaterThanOrEqual(2500);
    // Drawn again, not raised: next to nothing sits exactly on the floor.
    expect(floored.filter((ms) => ms === 2500).length).toBeLessThanOrEqual(1);
    expect(floored.filter((ms) => ms < 2600).length).toBeLessThan(40);
    // A floor no draw reaches is used itself, after the draws were given up.
    expect(new Set(await dwellsOf({ dwell_ms: 100, min_dwell_ms: 40_000 }))).toEqual(
      new Set([40_000]),
    );
  });

  it("dwells the persona's own human dwell when the pace names no median", async () => {
    const hand = motorProfile(SEED);
    const dwells: number[] = [];
    for (const seed of [1, 2, 3, 4].map(seedOf)) {
      const { run, pauses } = pacedRig({ seed });
      await run(
        Array.from({ length: 100 }, (_unused, index) => page(String(index))),
        {},
      );
      dwells.push(...pauses.map((pause) => pause.ms));
    }
    expect(dwells).toHaveLength(400);
    expect(Math.abs(quantile(dwells, 0.5) - hand.dwell.median) / hand.dwell.median).toBeLessThan(
      0.2,
    );
    expect(Math.max(...dwells)).toBeLessThanOrEqual(HUMAN_BOUNDS.dwellCapMs);
    expect(Math.min(...dwells)).toBeGreaterThanOrEqual(600);
  });

  it('replays for the same seeds, and differs for another seed or another persona', async () => {
    const flow: FlowAction[] = [
      page('a'),
      { action: 'click', selector: '#stay' },
      { action: 'click', selector: '#stay' },
      { action: 'click', selector: '#leave' },
      { action: 'extract', capture },
      { action: 'press', key: 'End' },
      page('b'),
    ];
    const paused = async (options: { seed?: string; persona?: string }) => {
      const { run, pauses, steps } = pacedRig({ ...options, leaves: ['#leave'] });
      await run(flow, { dwell_ms: 3000, min_dwell_ms: 800 });
      return { pauses, steps: steps().map((step) => [step.duration_ms, step.paced_ms]) };
    };
    const first = await paused({});
    expect(first.pauses.length).toBeGreaterThanOrEqual(7);
    expect(await paused({})).toEqual(first);
    const otherSeed = await paused({ seed: seedOf(7) });
    const otherPersona = await paused({ persona: seedOf(9) });
    for (const other of [otherSeed, otherPersona]) {
      // The same pauses in the same places, each of another length.
      expect(other.pauses.map((pause) => [pause.step, pause.wander])).toEqual(
        first.pauses.map((pause) => [pause.step, pause.wander]),
      );
      expect(other.pauses.map((pause) => pause.ms)).not.toEqual(
        first.pauses.map((pause) => pause.ms),
      );
    }
  });

  it('never leaves a constant time between two actions: the watch stays, a thinking time of its own follows', async () => {
    const { run, pauses, clicks, calls } = pacedRig();
    const outcome = await run(
      [
        page('a'),
        ...Array.from({ length: 60 }, () => ({ action: 'click', selector: '#stay' }) as const),
      ],
      {},
    );
    expect(outcome.ok).toBe(true);
    const thinking = pauses.filter((pause) => !pause.wander).map((pause) => pause.ms);
    // The first click follows the dwell on the page; every other follows a click.
    expect(thinking).toHaveLength(59);
    const [shortest, longest] = HUMAN_BOUNDS.thinkingMs;
    expect(Math.min(...thinking)).toBeGreaterThanOrEqual(shortest);
    expect(Math.max(...thinking)).toBeLessThanOrEqual(longest);
    expect(new Set(thinking).size).toBeGreaterThan(45);
    const own = tempo(SEED).thinking.median;
    expect(quantile(thinking, 0.5)).toBeGreaterThan(own * 0.7);
    expect(quantile(thinking, 0.5)).toBeLessThan(own * 1.4);
    // Callers rely on the watch for a navigation after a click: it is still asked for.
    expect(
      calls.filter((call) => call === `waitForNavigation ${NAVIGATION_WATCH_MS}`),
    ).toHaveLength(60);
    // From one click to the next: the click, the watch and the thinking time. Hardly two are alike.
    const gaps = clicks.slice(1).map((at, index) => Math.round(at - (clicks[index] ?? 0)));
    expect(gaps).toHaveLength(59);
    expect(Math.min(...gaps)).toBeGreaterThanOrEqual(NAVIGATION_WATCH_MS + shortest);
    expect(new Set(gaps).size).toBeGreaterThan(45);
    expect(Math.max(...gaps) - Math.min(...gaps)).toBeGreaterThan(500);
  });

  it('thinks before the first action that follows a read, and not before one that follows a dwell', async () => {
    const after = async (between: FlowAction[]) => {
      const { run, pauses } = pacedRig();
      await run([page('a'), ...between, { action: 'click', selector: '#stay' }], {});
      return pauses.filter((pause) => !pause.wander).map((pause) => pause.step);
    };
    expect(await after([])).toEqual([]);
    expect(await after([{ action: 'wait_for', selector: '#results' }])).toEqual([2]);
    expect(await after([{ action: 'assert', selector: '#results' }])).toEqual([2]);
    expect(await after([{ action: 'extract', capture }])).toEqual([2]);
    expect(await after([{ action: 'pdf', options: {} }])).toEqual([2]);
    expect(
      await after([{ action: 'screenshot', options: { full_page: false, format: 'png' } }]),
    ).toEqual([2]);
    // A flow that begins on a page somebody else loaded acts on it at once.
    const { run, pauses } = pacedRig();
    await run([{ action: 'click', selector: '#stay' }], {});
    expect(pauses).toEqual([]);
  });

  it('never dwells past the budget of the flow, whatever the median and the floor say', async () => {
    for (const pace of [{ dwell_ms: 60_000 }, { dwell_ms: 60_000, min_dwell_ms: 45_000 }]) {
      const { run, steps, pauses, elapsed } = pacedRig();
      const outcome = await run(
        [page('a'), { action: 'extract', capture }, page('b'), { action: 'back', human: false }],
        pace,
        10_000,
      );
      // The dwell ends where the reserve of the captures begins.
      const room = 10_000 - CAPTURE_RESERVE_MS;
      expect(pauses).toEqual([{ step: 0, ms: room, wander: true }]);
      expect(outcome).toEqual({ ok: true, dwellMs: room });
      expect(steps().map((step) => [step.action, step.ok, step.paced_ms])).toEqual([
        ['goto', true, room],
        ['extract', true, 0],
        // No time is left for a thinking time or a dwell; the steps still run.
        ['goto', true, 0],
        ['back', true, 0],
      ]);
      expect(elapsed()).toBe(room);
    }
  });

  it('fails the step whose pacing fails, and ends the flow there', async () => {
    const events: FlowEvent[] = [];
    const outcome = await runFlow(
      { actions: [page('a'), page('b')], capture, behavior: { pace: {} } },
      { ...rig().host, human: () => Promise.reject(new Error('the display has no input device')) },
      (event) => events.push(event),
    );
    expect(outcome).toEqual({ ok: false, dwellMs: 0 });
    expect(events).toHaveLength(1);
    expect(events).toMatchObject([
      { index: 0, action: 'goto', ok: false, error: 'the display has no input device' },
    ]);
  });
});

describe('the address patterns of wait_for', () => {
  const listing = 'http://fixture.kage.test/listing?page=2';
  it.each<[string, string, boolean]>([
    // Two stars are anything, slashes included.
    ['**/listing?page=2', listing, true],
    ['**/listing?page=2', 'https://example.org/shop/de/listing?page=2', true],
    ['**/listing?page=2', 'http://fixture.kage.test/listing?page=22', false],
    ['**/listing?page=2', 'http://fixture.kage.test/listing', false],
    ['**', listing, true],
    ['**/listing**', listing, true],
    ['http://fixture.kage.test/**', listing, true],
    ['http://fixture.kage.test/**', 'http://elsewhere.kage.test/listing', false],
    // One star stops at a slash.
    ['http://*/listing?page=*', listing, true],
    ['http://fixture.kage.test/*', listing, true],
    ['http://fixture.kage.test/*', 'http://fixture.kage.test/shop/listing', false],
    ['*://fixture.kage.test/*/item', 'https://fixture.kage.test/shop/item', true],
    ['*://fixture.kage.test/*/item', 'https://fixture.kage.test/shop/new/item', false],
    ['*', listing, false],
    // Alternatives, with wildcards and braces of their own.
    ['**/{listing,search}?page=2', listing, true],
    ['**/{search,results}?page=2', listing, false],
    ['http{,s}://fixture.kage.test/listing?page={1,2}', listing, true],
    ['{http,https}://fixture.kage.test/**', listing, true],
    ['**/{a/{b,c},d*}/end', 'https://example.org/a/c/end', true],
    ['**/{a/{b,c},d*}/end', 'https://example.org/dx/end', true],
    ['**/{a/{b,c},d*}/end', 'https://example.org/a/end', false],
    // Everything else is itself: a question mark, a dot, a plus, brackets, a brace without a partner.
    ['**/listing?page=2', 'http://fixture.kage.test/listingXpage=2', false],
    ['**/a.b', 'https://example.org/aXb', false],
    ['**/a.b', 'https://example.org/a.b', true],
    ['**/c++/(x)[1]$^|', 'https://example.org/c++/(x)[1]$^|', true],
    ['**/a{b', 'https://example.org/a{b', true],
    ['**/a}b,c', 'https://example.org/a}b,c', true],
    ['**/a,b', 'https://example.org/a,b', true],
    ['**/{,a}{,b}/{}', 'https://example.org/b/', true],
    ['**/{,a}{,b}/{}', 'https://example.org/ba/', false],
    ['**/{*{a,},b}c', 'https://example.org/xac', true],
    ['**/{*{a,},b}c', 'https://example.org/x/c', true],
    ['*://example.org/{*{a,},b}c', 'https://example.org/x/c', false],
    ['**/ü😀*', 'https://example.org/ü😀', true],
    // The whole address, from its first character to its last.
    ['http://fixture.kage.test/listing', listing, false],
    ['fixture.kage.test/listing?page=2', listing, true],
    [listing, listing, true],
    // A path, on whatever origin.
    ['/listing?page=2', listing, true],
    ['/listing?page=2', 'https://example.org:8443/listing?page=2', true],
    ['/listing?page=2', 'https://example.org/shop/listing?page=2', false],
    ['/**/item', 'https://example.org/shop/new/item', true],
    // No scheme and no slash: from the start, or after any slash.
    ['listing?page=2', listing, true],
    ['listing?page=2', 'https://example.org/shop/listing?page=2', true],
    ['listing?page=2', 'https://example.org/shop/a-listing?page=2', false],
    ['example.org/shop/**', 'https://example.org/shop/listing?page=2', true],
    ['about:blank', 'about:blank', true],
    // An address without a path has its slash.
    ['http://fixture.kage.test', 'http://fixture.kage.test/', true],
    ['http://fixture.kage.test', 'http://fixture.kage.test/listing', false],
    ['http://fixture.kage.test**', listing, true],
    // The fragment counts only for a pattern that names one.
    ['**/listing?page=2', `${listing}#top`, true],
    ['**/listing?page=2#top', `${listing}#top`, true],
    ['**/listing?page=2#top', `${listing}#bottom`, false],
    ['**/listing?page=2#top', listing, false],
    ['**/app#/cart/*', 'https://example.org/app#/cart/7', true],
  ])('%s against %s is %s', (glob, url, expected) => {
    expect(urlMatcher(glob)(url)).toBe(expected);
  });

  it('compiles a pattern once and matches any number of addresses', () => {
    const matches = urlMatcher('**/item/*');
    expect(
      ['https://a.test/item/1', 'https://a.test/item/', 'https://a.test/item/1/2'].map(matches),
    ).toEqual([true, true, false]);
    // A line break is a character like any other: nothing ends early.
    expect(urlMatcher('**')('https://a.test/a\nb')).toBe(true);
  });

  it('matches no address that is longer than the contract takes, its fragment included', () => {
    const longest = 'https://a.test/'.padEnd(MAX_URL_LENGTH, 'a');
    for (const glob of ['**', '/*', 'a.test/*', 'https://a.test/*', '**#*', longest]) {
      expect(urlMatcher(glob)(glob.includes('#') ? longest.replace(/a$/, '#') : longest)).toBe(
        true,
      );
      expect(urlMatcher(glob)(`${longest}a`)).toBe(false);
    }
    expect(urlMatcher('**')(`${longest.slice(1)}#`)).toBe(true);
    expect(urlMatcher('**')(`${longest}#`)).toBe(false);
  });

  it('compares an address with a pattern in one pass', () => {
    const random = new SeededRandom('0'.repeat(64), 'address patterns');
    const pick = (parts: readonly string[]) => parts[random.integer(0, parts.length - 1)] ?? '';
    const words = ['a', 'b', '/', 'a/b', '/a', '?a=b', '&'];
    const wildcards = ['*', '**', '{a,b}', '{,a}', '{a,{b,*}}'];
    const begins = ['', '/', 'https://a.test', 'https://a.test/', '**/'];
    for (let round = 0; round < 300; round += 1) {
      const glob =
        pick(begins) + Array.from({ length: 7 }, () => pick(words) + pick(wildcards)).join('');
      const url = `https://a.test/${Array.from({ length: 100 }, () => pick(words)).join('')}`;
      // For each character of the address, and for its end, the walk looks at
      // each place of the pattern once, and a place is led to by two at most.
      // A pattern that is an origin alone has one place more, for its slash.
      expect(addressWalker(glob)(url).steps, glob).toBeLessThanOrEqual(
        3 * (glob.length + 2) * (url.length + 1),
      );
    }
  });
});

describe('the console log of a context', () => {
  it('gives an operation the entries added since its mark, however many were dropped before', () => {
    const log = new ConsoleLog();
    const entry = (text: string) => ({
      level: 'info' as const,
      source: 'console-api',
      text,
      url: null,
    });
    log.add(entry('before'));
    const mark = log.mark();
    expect(log.since(mark)).toEqual([]);
    log.add(entry('one'));
    log.add(entry('two'));
    expect(log.since(mark).map((each) => each.text)).toEqual(['one', 'two']);
    for (let count = 0; count < 5000; count += 1) {
      log.add(entry(`n${count}`));
    }
    // Old entries are gone; marks still count from the beginning.
    expect(log.mark()).toBe(5003);
    expect(log.since(mark).length).toBeLessThanOrEqual(4000);
    expect(log.since(log.mark() - 2).map((each) => each.text)).toEqual(['n4998', 'n4999']);
  });
});
