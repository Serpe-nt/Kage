import type { SeededRandom } from '../seeded-random.js';
import type { InputDevice } from './device.js';

/** Something of the browser's own that keeps a page from the keys: a message, a window. */
export interface InTheWay {
  /** Whether it is there. It only looks: it is asked before the pause, after it and after the key. */
  readonly shown: () => Promise<boolean>;
  /**
   * Gives it the keys where it has not got them, right before the key:
   * whether it has them now. Without it nothing is pressed.
   */
  readonly ready?: () => Promise<boolean>;
  /** The key a person closes it with. */
  readonly key: 'Enter' | 'Escape';
}

/** The persona that closes it, and its page. */
export interface Closer {
  /** How long the persona looks at it first, in ms: drawn. */
  readonly drawLook: () => number;
  readonly random: () => SeededRandom;
  /** The persona's own hold of a key, in ms. */
  readonly hold: () => number;
  readonly device: () => Promise<Pick<InputDevice, 'keyDown' | 'keyUp' | 'flush'>>;
  /** Throws where the work this is done for is over. */
  readonly going: () => void;
  /** Whether the page is in front. */
  readonly inFront: () => Promise<boolean>;
}

/** How often, and how long apart, the page is looked at once the key was pressed: 1 s. */
const LOOKS = 20;
const REST_MS = 50;

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * Closes something of the browser's own by hand, as a person does: looks at
 * it for a moment and presses a key. Nothing is pressed where it went
 * meanwhile, or where it has not got the keys: the key would go to the page.
 *
 * @returns whether it is gone and the page is in front.
 */
export async function closeByHand(closer: Closer, what: InTheWay): Promise<boolean> {
  if (!(await what.shown())) {
    return false;
  }
  await sleep(closer.drawLook());
  if (await what.shown()) {
    closer.going();
    const device = await closer.device();
    const held = Math.max(35, closer.random().normal(closer.hold(), 14));
    if (what.ready !== undefined && !(await what.ready())) {
      return false;
    }
    closer.going();
    await device.keyDown(what.key);
    await sleep(held);
    await device.keyUp(what.key);
    await device.flush();
  }
  for (let look = 0; look < LOOKS; look += 1) {
    closer.going();
    if ((await closer.inFront()) && !(await what.shown())) {
      return true;
    }
    await sleep(REST_MS);
  }
  return false;
}
