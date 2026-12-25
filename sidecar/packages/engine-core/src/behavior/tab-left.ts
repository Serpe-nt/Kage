/**
 * How long after `Tab` went down the page is first asked whether it still
 * has the keys: the shortest gap a hand leaves between two keys, so that
 * the next key of a text is not held up.
 */
export const TAB_LOOK_AFTER_MS = 60;

/** How often in a row the page has to have the keys to have kept them, and the rest between. */
const KEPT_LOOKS = 2;
const KEPT_REST_MS = 20;
/** How often in a row it has to be without them to have lost them, and the rest between. */
const LEFT_LOOKS = 4;
const LEFT_REST_MS = 150;
/** The most looks, for a page whose focus comes and goes. */
const MOST_LOOKS = 12;

/** How a step fails whose `Tab` went past the page's last field, or before its first. */
export const TAB_LEFT = '`Tab` left the page';

/** Whether a key, or a combination as the driver writes it (`Shift+Tab`), moves the focus as `Tab` does. */
export const movesFocus = (key: string): boolean => key.split('+').at(-1) === 'Tab';

/**
 * Whether the focus went from the page into the browser's own buttons with
 * a `Tab` just pressed. The browser takes it there only once the page has
 * let the key pass, so one answer that the page has it is not enough; nor
 * is one that it has not, where it is on its way to another document.
 *
 * @param away whether the page is without the keys now.
 * @param besides whether something came in front of the page meanwhile: that has the keys then, and it was not `Tab`.
 */
export async function leftByTab(
  away: () => Promise<boolean>,
  besides: () => boolean,
  sleep: (ms: number) => Promise<void>,
): Promise<boolean> {
  let kept = 0;
  let left = 0;
  for (let look = 0; look < MOST_LOOKS && !besides(); look += 1) {
    if (await away()) {
      left += 1;
      kept = 0;
    } else {
      kept += 1;
      left = 0;
    }
    if (kept === KEPT_LOOKS) {
      return false;
    }
    if (left === LEFT_LOOKS) {
      return !besides();
    }
    await sleep(kept > 0 ? KEPT_REST_MS : LEFT_REST_MS);
  }
  return false;
}
