import type { FlowAction } from '@kage/contract';
import { describe, expect, it } from 'vitest';

import { BehaviorError } from '../behavior/index.js';
import { givesInput, inputLost, type InputSeen } from './input-reached.js';

/** A page the hand is at the top of, which was given nothing yet. */
const still: InputSeen = {
  born: 1,
  frames: '1 4 0',
  presses: 3,
  downs: 5,
  ups: 5,
  overs: 9,
  onTarget: false,
  overOther: false,
  otherAt: '8 90 300 90 visible 1',
  keysElsewhere: false,
  y: 0,
  end: 4000,
  wheelElsewhere: false,
};
const lost = (action: FlowAction, after: Partial<InputSeen> = {}, thrown?: unknown) =>
  inputLost(action, still, { ...still, ...after }, thrown);

describe('whether a step’s input reached the page (F413)', () => {
  it.each<[FlowAction, Partial<InputSeen>[]]>([
    // What of it says that it did, or that nobody can tell.
    [
      { action: 'click', selector: '#a' },
      [{ presses: 4 }, { overOther: true, onTarget: true }, { otherAt: '0 0 0 0 visible 1' }],
    ],
    [{ action: 'type', selector: '#a', text: 'x' }, [{ presses: 4 }]],
    [{ action: 'select', selector: '#a', value: '1' }, [{ presses: 4 }]],
    [{ action: 'hover', selector: '#a' }, [{ onTarget: true }, { onTarget: null }, { overs: 10 }]],
    [{ action: 'press', key: 'Tab' }, [{ downs: 6 }, { keysElsewhere: true }]],
    [{ action: 'press', key: 'Escape' }, [{ downs: 6 }, { ups: 6 }]],
    [{ action: 'scroll', depth: 0.5 }, [{ y: 80 }, { wheelElsewhere: true }, { end: 0 }]],
  ])('says so of %j only where the page shows nothing of it', (action, reached) => {
    expect(lost(action)).toBe(true);
    for (const after of [...reached, { born: 2 }, { frames: '1 0' }]) {
      expect(lost(action, after), JSON.stringify(after)).toBe(false);
    }
  });

  it('believes no pointer over another site’s frame that is not over what the step clicked', () => {
    expect(lost({ action: 'click', selector: '#a' }, { overOther: true })).toBe(true);
  });

  it('takes no key’s end for the key, but of the one that closes the question', () => {
    expect(lost({ action: 'press', key: 'Enter' }, { ups: 6 })).toBe(true);
  });

  it('knows a key that took the focus out of another site’s frame', () => {
    const inFrame = { ...still, keysElsewhere: true };
    expect(inputLost({ action: 'press', key: 'Tab' }, inFrame, still)).toBe(false);
  });

  it('asks nothing of a scroll that had no way to go', () => {
    expect(lost({ action: 'scroll', depth: 0.02 })).toBe(false);
    const down = { ...still, y: 3000 };
    // Up is a way like down, for the hand and for the driver.
    for (const human of [true, false]) {
      expect(inputLost({ action: 'scroll', depth: 0, human }, down, down)).toBe(true);
      expect(inputLost({ action: 'scroll', depth: 0.75, human }, down, down)).toBe(false);
    }
  });

  it('explains only the failures that lost input makes', () => {
    const unreachable = new BehaviorError('element_not_reachable', 'cannot be scrolled into view');
    const click: FlowAction = { action: 'click', selector: '#a' };
    expect(lost(click, {}, unreachable)).toBe(true);
    expect(lost(click, { y: 80 }, unreachable)).toBe(false);
    const atEnd = { ...still, y: 4000 };
    expect(inputLost(click, atEnd, atEnd, unreachable)).toBe(false);
    expect(lost(click, {}, new BehaviorError('element_not_found', 'no element matches'))).toBe(
      false,
    );
    expect(lost(click, {}, new Error('did not finish'))).toBe(false);
    expect(lost({ action: 'back' }, {}, new Error('there is no page to go back to'))).toBe(true);
    expect(lost({ action: 'back' }, { downs: 7 }, new Error('there is no page'))).toBe(false);
    expect(lost({ action: 'back' })).toBe(false);
  });

  it('is asked only of steps that use the mouse or the keyboard', () => {
    const uses = (human: boolean): FlowAction[] => [
      { action: 'type', selector: '#a', text: 'x', human },
      { action: 'select', selector: '#a', value: '1', human },
      { action: 'back', human },
    ];
    expect(uses(true).every(givesInput)).toBe(true);
    // The driver fills a field, chooses and goes back without them.
    expect(uses(false).some(givesInput)).toBe(false);
    expect(givesInput({ action: 'click', selector: '#a', human: false })).toBe(true);
    expect(givesInput({ action: 'goto', url: 'https://example.org/' })).toBe(false);
  });
});
