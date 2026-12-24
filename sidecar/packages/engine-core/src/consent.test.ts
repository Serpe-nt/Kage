import { Script } from 'node:vm';

import { CONSENT_ANSWER_ALLOWANCE_MS, type ConsentOptions } from '@kage/contract';
import { describe, expect, it } from 'vitest';

import { InputCovered, type Clock } from './behavior/device.js';
import { BehaviorError } from './behavior/human.js';
import {
  CONSENT_PREFIX,
  ConsentHand,
  consentAtExpression,
  consentBoxExpression,
  consentChoicesOffExpression,
  consentFindOf,
  consentLookExpression,
  consentShownExpression,
  controlOf,
  dialogOf,
  panelOf,
  settingsOf,
  type ConsentFind,
  type ConsentHandParts,
  type ConsentLook,
  type ConsentPage,
} from './consent.js';
import { silentLog, type EngineLog } from './engine.js';
import { SeededRandom } from './seeded-random.js';

const OPTIONS: ConsentOptions = {
  answer: 'reject',
  platforms: [
    {
      id: 'onetrust',
      marker: ['#onetrust-consent-sdk'],
      dialog: ['#onetrust-banner-sdk'],
      reject: ['#onetrust-reject-all-handler'],
      accept: ['#onetrust-accept-btn-handler'],
      settings: ['#onetrust-pc-btn-handler'],
      panel: ['#onetrust-pc-sdk'],
      panel_reject: ['.ot-pc-refuse-all-handler'],
      panel_save: ['.save-preference-btn-handler'],
      choices: ['#onetrust-pc-sdk input.category-switch-handler'],
    },
    {
      id: 'usercentrics',
      marker: ['#usercentrics-root'],
      shadow_host: '#usercentrics-root',
      dialog: ['[data-testid="uc-default-banner"]'],
      reject: ['[data-testid="uc-deny-all-button"]'],
      accept: ['[data-testid="uc-accept-all-button"]'],
    },
  ],
  text: { container: ['cookie'], reject: ['reject all'], accept: ['accept all'] },
  look_ms: 3000,
};

const NOTHING: ConsentLook = {
  platform: null,
  index: -1,
  marker: false,
  reject: false,
  accept: false,
  settings: false,
};
const ONETRUST: ConsentLook = {
  platform: 'onetrust',
  index: 0,
  marker: true,
  reject: true,
  accept: true,
  settings: true,
};

/** A clock that moves only when slept on. */
function fakeClock(): Clock & { slept: number[] } {
  let now = 0;
  const slept: number[] = [];
  return {
    slept,
    now: () => now,
    sleep: (ms: number) => {
      slept.push(ms);
      now += Math.max(0, ms);
      return Promise.resolve();
    },
  };
}

/** A page that shows what its script says, look by look. */
function fakePage(
  looks: (ConsentLook | null)[],
  options: {
    on?: boolean[];
    shows?: boolean[];
    off?: boolean[];
    showing?: (find: ConsentFind) => boolean | null;
  } = {},
) {
  const on = [...(options.on ?? [true])];
  const shows = [...(options.shows ?? [false])];
  const off = [...(options.off ?? [true])];
  const asked: {
    onControl: ConsentFind[];
    shows: ConsentFind[];
    off: ConsentFind[];
    looks: number;
  } = {
    onControl: [],
    shows: [],
    off: [],
    looks: 0,
  };
  const page: ConsentPage = {
    look: () => {
      asked.looks += 1;
      const next = looks.length > 1 ? looks.shift() : looks[0];
      return Promise.resolve(next === undefined ? NOTHING : next);
    },
    onControl: (find) => {
      asked.onControl.push(find);
      return Promise.resolve(on.length > 1 ? (on.shift() ?? false) : (on[0] ?? false));
    },
    shows: (find) => {
      asked.shows.push(find);
      if (options.showing !== undefined) {
        return Promise.resolve(options.showing(find));
      }
      return Promise.resolve(shows.length > 1 ? (shows.shift() ?? false) : (shows[0] ?? false));
    },
    choicesOff: (find) => {
      asked.off.push(find);
      return Promise.resolve(off.length > 1 ? (off.shift() ?? false) : (off[0] ?? false));
    },
  };
  return { page, asked };
}

/** A hand that records what it was asked to do, and with which stream. */
function fakeHand(options: { hover?: Error; thinking?: number; covered?: number } = {}) {
  const done: string[] = [];
  let stream: SeededRandom | null = null;
  const hand: ConsentHandParts = {
    aside: async (random, work) => {
      stream = random;
      try {
        return await work();
      } finally {
        stream = null;
      }
    },
    hover: (selector: string) => {
      done.push(`hover ${selector}`);
      if (stream === null) {
        throw new Error('the hand moved outside its own stream');
      }
      return options.hover === undefined ? Promise.resolve() : Promise.reject(options.hover);
    },
    pressButton: () => {
      if (done.filter((step) => step === 'covered').length < (options.covered ?? 0)) {
        done.push('covered');
        return Promise.reject(new InputCovered('something is in front'));
      }
      done.push('press');
      return Promise.resolve();
    },
    drawThinking: () => options.thinking ?? 700,
  };
  return { hand, done };
}

const recording = (): EngineLog & { lines: string[] } => {
  const lines: string[] = [];
  return {
    lines,
    info: (_fields, message) => lines.push(`info ${message}`),
    warn: (_fields, message) => lines.push(`warn ${message}`),
    error: (_fields, message) => lines.push(`error ${message}`),
  };
};

const stream = () => new SeededRandom('c'.repeat(64), 'consent:request');

describe('the answer to a consent dialog (F89)', () => {
  it('answers a dialog it sees before the first scroll by hand, on the control asked for', async () => {
    const { page, asked } = fakePage([ONETRUST]);
    const { hand, done } = fakeHand();
    const clock = fakeClock();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, clock);
    expect(consent.report).toEqual({
      outcome: 'not_seen',
      platform: null,
      asked: 'reject',
      answered: null,
      layer: null,
    });
    expect(await consent.first()).toBe(true);
    const control = { host: null, selectors: ['#onetrust-reject-all-handler'] };
    expect(done).toEqual([`hover ${CONSENT_PREFIX}${JSON.stringify(control)}`, 'press']);
    expect(asked.onControl).toEqual([control]);
    // The persona read the dialog first; then it looked whether it went away.
    expect(clock.slept[0]).toBe(700);
    expect(asked.shows).toEqual([{ host: null, selectors: ['#onetrust-banner-sdk'], area: true }]);
    expect(consent.report).toEqual({
      outcome: 'answered',
      platform: 'onetrust',
      asked: 'reject',
      answered: 'reject',
      layer: 1,
    });
    // Once seen, nothing is looked for again.
    const looks = asked.looks;
    expect(await consent.between()).toBe(false);
    expect(await consent.first()).toBe(false);
    expect(asked.looks).toBe(looks);
  });

  it('accepts where the policy says so, inside a shadow root', async () => {
    const look: ConsentLook = {
      platform: 'usercentrics',
      index: 1,
      marker: true,
      reject: true,
      accept: true,
      settings: false,
    };
    const { page, asked } = fakePage([look]);
    const { hand } = fakeHand();
    const consent = new ConsentHand(
      { ...OPTIONS, answer: 'accept' },
      page,
      hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await consent.first();
    expect(asked.onControl).toEqual([
      { host: '#usercentrics-root', selectors: ['[data-testid="uc-accept-all-button"]'] },
    ]);
    expect(consent.report).toMatchObject({
      outcome: 'answered',
      platform: 'usercentrics',
      answered: 'accept',
    });
  });

  it('leaves a page with no dialog as it was: one look, no wait, no input', async () => {
    const { page, asked } = fakePage([NOTHING]);
    const { hand, done } = fakeHand();
    const clock = fakeClock();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, clock);
    expect(await consent.first()).toBe(false);
    expect(await consent.between()).toBe(false);
    expect(asked.looks).toBe(2);
    expect(done).toEqual([]);
    expect(clock.slept).toEqual([]);
    expect(consent.report.outcome).toBe('not_seen');
  });

  it('waits a drawn while for a dialog whose platform is on the page, and no longer', async () => {
    const marked = { ...NOTHING, marker: true };
    // The dialog comes at the fourth look.
    const late = fakePage([marked, marked, marked, ONETRUST]);
    const clock = fakeClock();
    const consent = new ConsentHand(
      OPTIONS,
      late.page,
      fakeHand().hand,
      stream(),
      silentLog,
      clock,
    );
    expect(await consent.first()).toBe(true);
    expect(consent.report.outcome).toBe('answered');
    expect(clock.slept.slice(0, 3)).toEqual([200, 200, 200]);
    // A platform that never shows one (a returning visitor): the persona
    // looks for between half of look_ms and all of it, then reads on.
    for (const seed of ['a', 'b', 'c']) {
      const never = fakePage([marked]);
      const waited = fakeClock();
      const quiet = new ConsentHand(
        OPTIONS,
        never.page,
        fakeHand().hand,
        new SeededRandom('c'.repeat(64), `consent:${seed}`),
        silentLog,
        waited,
      );
      expect(await quiet.first()).toBe(false);
      expect(waited.now()).toBeGreaterThanOrEqual(1500);
      expect(waited.now()).toBeLessThanOrEqual(3000);
      expect(quiet.report.outcome).toBe('not_seen');
      // It goes on looking between turns of the wheel.
      expect(await quiet.between()).toBe(false);
    }
    // With look_ms 0 nothing is waited for.
    const none = fakeClock();
    await new ConsentHand(
      { ...OPTIONS, look_ms: 0 },
      fakePage([marked]).page,
      fakeHand().hand,
      stream(),
      silentLog,
      none,
    ).first();
    expect(none.now()).toBe(0);
  });

  it('answers a dialog that shows only after the scrolling began', async () => {
    const { page } = fakePage([NOTHING, ONETRUST]);
    const { hand, done } = fakeHand();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, fakeClock());
    expect(await consent.first()).toBe(false);
    expect(await consent.between()).toBe(true);
    expect(done.at(-1)).toBe('press');
    expect(consent.report.outcome).toBe('answered');
  });

  it('leaves a dialog with no control for the answer asked, and clicks nothing else', async () => {
    // No refusal and no settings to open on the first layer.
    const { page } = fakePage([{ ...ONETRUST, reject: false, settings: false }]);
    const { hand, done } = fakeHand();
    const log = recording();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), log, fakeClock());
    expect(await consent.first()).toBe(false);
    expect(done).toEqual([]);
    expect(consent.report).toEqual({
      outcome: 'no_control',
      platform: 'onetrust',
      asked: 'reject',
      answered: null,
      layer: 1,
    });
    // It looks again as it reads on, and says so once.
    expect(await consent.between()).toBe(false);
    expect(log.lines).toEqual([
      'info a consent dialog showed with no control in reach for the answer asked: it is left',
    ]);
  });

  it('answers a dialog whose control comes only as the page is read', async () => {
    const bare = { ...ONETRUST, reject: false, settings: false };
    const { page } = fakePage([bare, bare, ONETRUST]);
    const { hand, done } = fakeHand();
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, fakeClock());
    expect(await consent.first()).toBe(false);
    expect(await consent.between()).toBe(false);
    expect(consent.report).toMatchObject({ outcome: 'no_control', layer: 1 });
    expect(await consent.between()).toBe(true);
    expect(done.at(-1)).toBe('press');
    expect(consent.report).toMatchObject({ outcome: 'answered', layer: 1 });
  });

  it('is done within the time both bounds of a navigation count for it', async () => {
    // The slowest hand there is, every read of two seconds, and a dialog that stays.
    const clock = fakeClock();
    const slow = fakePage([ONETRUST], { on: [false, true], shows: [true] });
    const { page } = slow;
    const slowly =
      <A, T>(read: (of: A) => Promise<T>) =>
      async (of: A) => {
        await clock.sleep(2000);
        return read(of);
      };
    page.shows = slowly(page.shows.bind(page));
    page.onControl = slowly(page.onControl.bind(page));
    const { hand } = fakeHand({ thinking: 5000 });
    const hover = hand.hover.bind(hand);
    hand.hover = async (selector) => {
      await clock.sleep(4000);
      await hover(selector);
    };
    const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, clock);
    await consent.first();
    expect(consent.report.outcome).toBe('still_shown');
    expect(slow.asked.shows.length).toBeGreaterThan(1);
    expect(clock.now()).toBeLessThanOrEqual(CONSENT_ANSWER_ALLOWANCE_MS + 2500);
  });

  it('does not click where something lies over the control, or the control cannot be reached', async () => {
    const covered = fakePage([ONETRUST], { on: [false, false] });
    const first = fakeHand();
    const consent = new ConsentHand(
      OPTIONS,
      covered.page,
      first.hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    expect(await consent.first()).toBe(true);
    // The hand went twice, as for a link, and never pressed.
    expect(first.done.filter((step) => step === 'press')).toEqual([]);
    expect(first.done).toHaveLength(2);
    expect(consent.report).toMatchObject({ outcome: 'not_on_control', answered: null });
    // A second try that lands is pressed.
    const second = fakePage([ONETRUST], { on: [false, true] });
    const hand = fakeHand();
    const again = new ConsentHand(
      OPTIONS,
      second.page,
      hand.hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await again.first();
    expect(hand.done.at(-1)).toBe('press');
    expect(again.report.outcome).toBe('answered');
    // A control that cannot be brought into view.
    const away = fakeHand({ hover: new BehaviorError('element_not_reachable', 'away') });
    const log = recording();
    const unreachable = new ConsentHand(
      OPTIONS,
      fakePage([ONETRUST]).page,
      away.hand,
      stream(),
      log,
      fakeClock(),
    );
    await unreachable.first();
    expect(unreachable.report.outcome).toBe('not_on_control');
    expect(log.lines).toHaveLength(1);
    // Anything else the hand throws is no business of the answer's.
    const broken = fakeHand({ hover: new Error('the display went away') });
    await expect(
      new ConsentHand(
        OPTIONS,
        fakePage([ONETRUST]).page,
        broken.hand,
        stream(),
        silentLog,
        fakeClock(),
      ).first(),
    ).rejects.toThrow('the display went away');
  });

  it('goes to the control again, and looks again, where something came in front at the press', async () => {
    const once = fakePage([ONETRUST]);
    const { hand, done } = fakeHand({ covered: 1 });
    const consent = new ConsentHand(OPTIONS, once.page, hand, stream(), silentLog, fakeClock());
    await consent.first();
    expect(done.map((step) => step.split(' ')[0])).toEqual(['hover', 'covered', 'hover', 'press']);
    expect(once.asked.onControl).toHaveLength(2);
    expect(consent.report.outcome).toBe('answered');
    // One that comes each time ends the answer with its time, and nothing is pressed.
    const always = fakeHand({ covered: Infinity });
    const log = recording();
    const given = new ConsentHand(
      OPTIONS,
      fakePage([ONETRUST]).page,
      always.hand,
      stream(),
      log,
      fakeClock(),
    );
    await given.first();
    expect(always.done).not.toContain('press');
    expect(given.report.answered).toBeNull();
    expect(log.lines).toHaveLength(1);
    // One that stays: the hand says so, and nothing is pressed.
    const stays = fakeHand({ hover: new BehaviorError('window_stays', 'still open') });
    const left = new ConsentHand(
      OPTIONS,
      fakePage([ONETRUST]).page,
      stays.hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await left.first();
    expect(stays.done).toHaveLength(1);
    expect(left.report).toMatchObject({ outcome: 'not_on_control', answered: null });
  });

  it('says so when the dialog still shows after the click', async () => {
    const { page, asked } = fakePage([ONETRUST], { shows: [true] });
    const consent = new ConsentHand(
      OPTIONS,
      page,
      fakeHand().hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    expect(await consent.first()).toBe(true);
    expect(asked.shows.length).toBeGreaterThan(5);
    expect(consent.report).toEqual({
      outcome: 'still_shown',
      platform: 'onetrust',
      asked: 'reject',
      answered: 'reject',
      layer: 1,
    });
  });

  it('takes a page it cannot read after the click for neither gone nor shown', async () => {
    const unread = fakePage([ONETRUST], { showing: () => null });
    const log = recording();
    const consent = new ConsentHand(
      OPTIONS,
      unread.page,
      fakeHand().hand,
      stream(),
      log,
      fakeClock(),
    );
    await consent.first();
    expect(consent.report).toMatchObject({ outcome: 'answered', layer: 1 });
    expect(log.lines).toContain(
      'warn the persona answered a consent dialog, and the page could not be read after',
    );
    // Read shown once, then never again: still shown, as far as it saw.
    let reads = 0;
    const once = fakePage([ONETRUST], { showing: () => (reads++ === 0 ? true : null) });
    const still = new ConsentHand(
      OPTIONS,
      once.page,
      fakeHand().hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await still.first();
    expect(still.report).toMatchObject({ outcome: 'still_shown', layer: 1 });
  });

  it('stops looking at a page it cannot read', async () => {
    const { page, asked } = fakePage([null]);
    const consent = new ConsentHand(
      OPTIONS,
      page,
      fakeHand().hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    expect(await consent.first()).toBe(false);
    expect(await consent.between()).toBe(false);
    expect(asked.looks).toBe(1);
    expect(consent.report.outcome).toBe('not_seen');
  });

  describe('a first layer with no refusal: the settings layer (owner, 2026-12-21)', () => {
    const FIRST = { ...ONETRUST, reject: false };
    const SETTINGS = { host: null, selectors: ['#onetrust-pc-btn-handler'] };
    const PANEL = { host: null, selectors: ['#onetrust-pc-sdk'], area: true };
    const REJECT = { host: null, selectors: ['.ot-pc-refuse-all-handler'] };
    const SAVE = { host: null, selectors: ['.save-preference-btn-handler'] };
    const CHOICES = {
      host: null,
      selectors: ['#onetrust-pc-sdk input.category-switch-handler'],
      panel: ['#onetrust-pc-sdk'],
    };
    const BANNER = { host: null, selectors: ['#onetrust-banner-sdk'], area: true };
    const hovered = (find: ConsentFind) => `hover ${CONSENT_PREFIX}${JSON.stringify(find)}`;
    /**
     * What shows, by what the hand did: the banner until its settings are
     * opened, then the settings layer with the controls given, and nothing
     * once the second press answered.
     */
    const showing =
      (done: string[], layer: { open: boolean; reject: boolean; save: boolean }) =>
      (find: ConsentFind) => {
        const presses = done.filter((entry) => entry === 'press').length;
        const key = JSON.stringify(find);
        if (key === JSON.stringify(BANNER)) {
          return presses === 0;
        }
        if (presses !== 1 || !layer.open) {
          return false;
        }
        return (
          key === JSON.stringify(PANEL) ||
          (key === JSON.stringify(REJECT) && layer.reject) ||
          (key === JSON.stringify(SAVE) && layer.save)
        );
      };
    const settingsVisit = (
      layer: { open: boolean; reject: boolean; save: boolean },
      off: boolean[] = [true],
      thinking = 700,
    ) => {
      const { hand, done } = fakeHand({ thinking });
      const { page, asked } = fakePage([FIRST], { showing: showing(done, layer), off });
      const clock = fakeClock();
      const consent = new ConsentHand(OPTIONS, page, hand, stream(), silentLog, clock);
      return { consent, done, asked, clock };
    };

    it('opens the settings by hand and clicks their plain refusal', async () => {
      const { consent, done, asked, clock } = settingsVisit({
        open: true,
        reject: true,
        save: true,
      });
      expect(await consent.first()).toBe(true);
      expect(done).toEqual([hovered(SETTINGS), 'press', hovered(REJECT), 'press']);
      expect(asked.onControl).toEqual([SETTINGS, REJECT]);
      expect(asked.shows).toEqual([PANEL, REJECT, BANNER, PANEL]);
      // It read each layer before its hand went there; it never read a choice.
      expect(clock.slept.filter((ms) => ms === 700)).toHaveLength(2);
      expect(asked.off).toEqual([]);
      expect(consent.report).toEqual({
        outcome: 'answered',
        platform: 'onetrust',
        asked: 'reject',
        answered: 'reject',
        layer: 2,
      });
    });

    it('saves where the layer has no refusal and every choice reads off, read again before the press', async () => {
      const { consent, done, asked } = settingsVisit({ open: true, reject: false, save: true });
      await consent.first();
      expect(done).toEqual([hovered(SETTINGS), 'press', hovered(SAVE), 'press']);
      expect(asked.off).toEqual([CHOICES, CHOICES]);
      // Where the pointer rests is the last thing read before the press.
      expect(asked.onControl).toEqual([SETTINGS, SAVE, SAVE]);
      expect(consent.report).toMatchObject({ outcome: 'answered', answered: 'reject', layer: 2 });
    });

    it('never saves a choice that reads on, and never turns one: it leaves the dialog', async () => {
      const { consent, done, asked } = settingsVisit({ open: true, reject: false, save: true }, [
        false,
      ]);
      expect(await consent.first()).toBe(true);
      // One click, to open the settings; none on the layer.
      expect(done).toEqual([hovered(SETTINGS), 'press']);
      // It looked a while for a way it could take, and found none.
      expect(asked.off.length).toBe(10);
      expect(consent.report).toEqual({
        outcome: 'no_control',
        platform: 'onetrust',
        asked: 'reject',
        answered: null,
        layer: 2,
      });
    });

    it('does not press a save whose choice turned on while the pointer went there', async () => {
      const { consent, done } = settingsVisit({ open: true, reject: false, save: true }, [
        true,
        false,
      ]);
      await consent.first();
      expect(done).toEqual([hovered(SETTINGS), 'press', hovered(SAVE)]);
      expect(consent.report).toMatchObject({ outcome: 'no_control', layer: 2 });
    });

    it('leaves a dialog whose settings never open, after a short look', async () => {
      const { consent, done, clock } = settingsVisit({ open: false, reject: false, save: false });
      await consent.first();
      expect(done).toEqual([hovered(SETTINGS), 'press']);
      expect(clock.slept.filter((ms) => ms === 200)).toHaveLength(10);
      expect(consent.report).toMatchObject({ outcome: 'no_control', answered: null, layer: 2 });
    });

    it('opens no settings to accept, and none a platform does not name', async () => {
      const accepting = fakePage([{ ...ONETRUST, accept: false }]);
      const accept = fakeHand();
      const consent = new ConsentHand(
        { ...OPTIONS, answer: 'accept' },
        accepting.page,
        accept.hand,
        stream(),
        silentLog,
        fakeClock(),
      );
      await consent.first();
      expect(accept.done).toEqual([]);
      expect(consent.report).toMatchObject({ outcome: 'no_control', layer: 1 });
      const bare = {
        ...OPTIONS,
        platforms: OPTIONS.platforms.map((platform) => ({ ...platform, settings: [] })),
      };
      expect(settingsOf(bare, FIRST)).toBeNull();
      // A save with no choices to read is no save the persona clicks.
      const blind = {
        ...OPTIONS,
        platforms: OPTIONS.platforms.map((platform) => ({
          ...platform,
          panel_reject: [],
          choices: [],
        })),
      };
      expect(panelOf(blind, FIRST)).toBeNull();
      // Nor is one of a layer that is not named: its other choices could not be read.
      const loose = {
        ...OPTIONS,
        platforms: OPTIONS.platforms.map((platform) => ({ ...platform, panel: [] })),
      };
      expect(panelOf(loose, FIRST)).toEqual({
        reject: REJECT,
        save: null,
        choices: null,
        shown: { host: null, selectors: [...REJECT.selectors, ...SAVE.selectors] },
      });
      expect(panelOf(OPTIONS, FIRST)).toEqual({
        reject: REJECT,
        save: SAVE,
        choices: CHOICES,
        shown: PANEL,
      });
    });

    it('stops starting steps once its time is used up, and says where it stopped', async () => {
      // A thought of 25 s: the settings open, and nothing after is started.
      const { consent, done, asked } = settingsVisit(
        { open: true, reject: true, save: true },
        [true],
        25_000,
      );
      expect(await consent.first()).toBe(true);
      expect(done).toEqual([hovered(SETTINGS), 'press']);
      expect(asked.shows).toEqual([]);
      expect(consent.report).toMatchObject({ outcome: 'no_control', answered: null, layer: 2 });
    });

    it('says what it had done when the page goes on to another document mid-answer', async () => {
      const moved = new Error('the page went on to another document');
      // Before any press: seen, nothing pressed.
      const before = fakePage([FIRST]);
      before.page.onControl = () => Promise.reject(moved);
      const early = new ConsentHand(
        OPTIONS,
        before.page,
        fakeHand().hand,
        stream(),
        silentLog,
        fakeClock(),
      );
      await expect(early.first()).rejects.toBe(moved);
      expect(early.report).toEqual({
        outcome: 'not_on_control',
        platform: 'onetrust',
        asked: 'reject',
        answered: null,
        layer: 1,
      });
      // After the refusal's press, at the first look whether it went away:
      // answered, as it was.
      const pressed = fakePage([ONETRUST]);
      pressed.page.shows = () => Promise.reject(moved);
      const going = new ConsentHand(
        OPTIONS,
        pressed.page,
        fakeHand().hand,
        stream(),
        silentLog,
        fakeClock(),
      );
      await expect(going.first()).rejects.toBe(moved);
      expect(going.report).toEqual({
        outcome: 'answered',
        platform: 'onetrust',
        asked: 'reject',
        answered: 'reject',
        layer: 1,
      });
      // After the settings were opened: left there.
      const after = fakePage([FIRST]);
      after.page.shows = () => Promise.reject(moved);
      const late = new ConsentHand(
        OPTIONS,
        after.page,
        fakeHand().hand,
        stream(),
        silentLog,
        fakeClock(),
      );
      await expect(late.first()).rejects.toBe(moved);
      expect(late.report).toMatchObject({ outcome: 'no_control', answered: null, layer: 2 });
    });

    it("opens the fallback's settings by their words, and saves only by the choices of its own dialog", () => {
      const options: ConsentOptions = {
        ...OPTIONS,
        text: {
          container: ['cookie'],
          reject: ['reject all', 'reject'],
          accept: ['accept all'],
          settings: ['settings'],
          panel_reject: ['reject all'],
          save: ['save'],
        },
      };
      const text: ConsentLook = { ...NOTHING, platform: 'text', accept: true, settings: true };
      expect(settingsOf(options, text)).toEqual({
        container: ['cookie'],
        phrases: ['settings'],
        beside: ['accept all'],
      });
      const save = { container: ['cookie'], phrases: ['save'] };
      expect(panelOf(options, text)).toEqual({
        reject: { container: ['cookie'], phrases: ['reject all'] },
        save,
        choices: save,
        shown: { container: ['cookie'], phrases: ['reject all', 'save'] },
      });
      expect(settingsOf(OPTIONS, text)).toBeNull();
    });
  });

  it('answers the fallback by visible text with its own phrases', async () => {
    const text: ConsentLook = {
      platform: 'text',
      index: -1,
      marker: false,
      reject: true,
      accept: true,
      settings: false,
    };
    const { page, asked } = fakePage([text]);
    const consent = new ConsentHand(
      OPTIONS,
      page,
      fakeHand().hand,
      stream(),
      silentLog,
      fakeClock(),
    );
    await consent.first();
    expect(asked.onControl).toEqual([{ container: ['cookie'], phrases: ['reject all'] }]);
    expect(asked.shows).toEqual([{ container: ['cookie'], phrases: ['reject all', 'accept all'] }]);
    expect(consent.report).toMatchObject({ platform: 'text', outcome: 'answered' });
    // Without a fallback there is nothing to find.
    expect(controlOf({ ...OPTIONS, text: null }, text, 'reject')).toBeNull();
    expect(dialogOf({ ...OPTIONS, text: null }, text)).toBeNull();
    expect(controlOf(OPTIONS, { ...ONETRUST, index: 9 }, 'reject')).toBeNull();
    expect(dialogOf(OPTIONS, { ...ONETRUST, index: 9 })).toBeNull();
  });

  it('writes its looks as reads that name only what the recognisers name', () => {
    const look = consentLookExpression(OPTIONS);
    expect(look).toContain('#onetrust-banner-sdk');
    expect(look).toContain('"host":"#usercentrics-root"');
    expect(look).toContain('"reject all"');
    // A dialog is one in view, and a text dialog says "cookie".
    expect(look).toContain('inReach');
    expect(look).toContain("includes('cookie')");
    expect(consentFindOf(`${CONSENT_PREFIX}{not json`)).toBeNull();
    // Reads, not writes: no click, no focus, no event and no change of the page.
    for (const expression of [
      look,
      consentBoxExpression({ host: null, selectors: ['#a'] }),
      consentAtExpression({ container: ['cookie'], phrases: ['ok'] }, { x: 10.4, y: 20.6 }),
      consentShownExpression({ host: '#h', selectors: ['#b'] }),
      consentChoicesOffExpression({ host: null, selectors: ['#c input'] }),
      consentChoicesOffExpression({ container: ['cookie'], phrases: ['save'] }),
    ]) {
      for (const write of [
        '.click(',
        'dispatchEvent',
        '.focus(',
        'setAttribute',
        'remove(',
        'appendChild',
        'innerHTML =',
        'cookie =',
      ]) {
        expect(expression, write).not.toContain(write);
      }
      // Each is one expression the engine can evaluate.
      expect(() => new Script(`(${expression});`)).not.toThrow();
    }
    expect(consentAtExpression({ host: null, selectors: ['#a'] }, { x: 10.4, y: 20.6 })).toContain(
      'elementFromPoint(10, 21)',
    );
    expect(consentFindOf(`${CONSENT_PREFIX}{"host":null,"selectors":["#a"]}`)).toEqual({
      host: null,
      selectors: ['#a'],
    });
    expect(consentFindOf('#a')).toBeNull();
    expect(consentFindOf('kage-link:{}')).toBeNull();
  });
});
