import { setTimeout as pause } from 'node:timers/promises';

import type { CDPSession } from 'patchright';

/** How long a tab has to close before Chrome is told again, and how often it is. */
const CLOSE_AGAIN_MS = 1000;
const CLOSE_TRIES = 5;

/** The address of Chrome's print preview, a page of its own over the one that is printed. */
const PRINT_PREVIEW = 'chrome://print';

/** How often, and how many times at most, Chrome is asked whose a print preview is. */
const WHOSE_REST_MS = 50;
const WHOSE_LOOKS = 40;

/**
 * Closes a tab. Chrome says yes to a close that comes in the moment its own
 * page replaces the document of a load that failed, and keeps the tab
 * (measured on 155): so it is told again until the tab is gone (the third
 * review of #118), or was told {@link CLOSE_TRIES} times: a tab that stays
 * holds nobody for good.
 *
 * @param close tells Chrome, and settles once the tab is gone.
 * @param again tells Chrome once more.
 * @returns whether the tab is gone.
 */
export async function closeTab(
  close: () => Promise<unknown>,
  again: () => Promise<unknown>,
  wait: (ms: number) => Promise<unknown> = (ms) => pause(ms, undefined, { ref: false }),
): Promise<boolean> {
  const gone = close().then(
    () => true,
    () => true,
  );
  for (let told = 0; told < CLOSE_TRIES; told += 1) {
    if (await Promise.race([gone, wait(CLOSE_AGAIN_MS).then(() => false)])) {
      return true;
    }
    // Not waited for: a tab that hangs may answer nothing.
    again().catch(() => undefined);
  }
  return Promise.race([gone, wait(CLOSE_AGAIN_MS).then(() => false)]);
}

/** A tab as the browser process tells of it. */
interface OpenTab {
  url: string;
  /** Whether its page can reach the one that opened it, and so may run in the same process. */
  reaches: boolean;
  /** Settles once the tab is closed. */
  readonly gone: Promise<void>;
  readonly went: () => void;
}

/**
 * Every tab of one browser, from the moment Chrome opened it (F280). The
 * driver reports a tab a page opened only once the site answered it, which
 * the site may put off for as long as it likes. The browser process tells
 * of its targets at once, to a debugger session of its own: nothing is
 * attached to a page for it, and no page can notice.
 */
export class TabTargets {
  private readonly open = new Map<string, OpenTab>();
  /** The closes under way: a tab is told to close by one of them. */
  private readonly closing = new Map<string, Promise<boolean>>();
  /** The tabs that did not close (F261). */
  private readonly givenUp = new Set<string>();
  private readonly listeners: (() => void)[] = [];
  /** The print previews that are open, each with the tab it is of; `null` where that is not known. */
  private readonly previews = new Map<string, string | null>();
  private readonly previewListeners: (() => void)[] = [];

  private constructor(private readonly browser: CDPSession) {
    browser.on('Target.targetCreated', ({ targetInfo }) => {
      // Chrome's own bubbles, workers and a tab it renders ahead are no `page`.
      if (targetInfo.type === 'page') {
        let went: () => void = () => undefined;
        const gone = new Promise<void>((resolve) => {
          went = resolve;
        });
        const { targetId, url, canAccessOpener: reaches } = targetInfo;
        this.open.set(targetId, { url, reaches, gone, went });
        for (const listener of this.listeners) {
          listener();
        }
      }
    });
    browser.on('Target.targetInfoChanged', ({ targetInfo }) => {
      const tab = this.open.get(targetInfo.targetId);
      if (tab !== undefined) {
        tab.url = targetInfo.url;
        tab.reaches = targetInfo.canAccessOpener;
      }
      // Made as a target of no kind, it has its address a moment later.
      if (targetInfo.url.startsWith(PRINT_PREVIEW) && !this.previews.has(targetInfo.targetId)) {
        this.previews.set(targetInfo.targetId, null);
        this.tellPreview();
        // The browser may go meanwhile.
        this.findWhose(targetInfo.targetId).catch(() => undefined);
      }
    });
    browser.on('Target.targetDestroyed', ({ targetId }) => {
      this.open.get(targetId)?.went();
      this.open.delete(targetId);
      this.previews.delete(targetId);
    });
  }

  /** Knows the tabs that are open, and every later one. */
  static async of(browser: CDPSession): Promise<TabTargets> {
    const tabs = new TabTargets(browser);
    await browser.send('Target.setDiscoverTargets', { discover: true });
    return tabs;
  }

  /** The tabs besides `current`, without those that were given up. */
  besides(current: string): string[] {
    return [...this.open.keys()].filter((id) => id !== current && !this.givenUp.has(id));
  }

  /** The address the tab shows; empty until its first document came. */
  urlOf(id: string): string {
    return this.open.get(id)?.url ?? '';
  }

  /** Calls `listener` whenever Chrome opened a tab, whoever asked for it. */
  onOpened(listener: () => void): void {
    this.listeners.push(listener);
  }

  /**
   * The print preview behind which the page of `current` stands still, and
   * the tab it is open over (F579): `current`, or a tab whose page can reach
   * the one that opened it, and so may hold that one up as well. One of
   * which nobody knows whose it is counts only while `current` is the only
   * tab.
   */
  previewHolding(current: string): { readonly preview: string; readonly tab: string } | null {
    const alone = this.besides(current).length === 0;
    for (const [preview, whose] of this.previews) {
      const tab = alone ? current : whose;
      if (tab !== null && (tab === current || this.open.get(tab)?.reaches === true)) {
        return { preview, tab };
      }
    }
    return null;
  }

  /**
   * Finds the tab a print preview is of. Chrome says it by the preview's
   * title alone, which is that of the tab some 100 ms after it opened, and
   * tells of no change of it. Where two tabs have that title it stays unknown.
   */
  private async findWhose(preview: string): Promise<void> {
    for (let look = 0; look < WHOSE_LOOKS && this.previews.has(preview); look += 1) {
      await pause(WHOSE_REST_MS, undefined, { ref: false });
      const { targetInfos } = await this.browser.send('Target.getTargets');
      const title = targetInfos.find((target) => target.targetId === preview)?.title;
      const [tab, second] = targetInfos.filter(
        (target) => target.title === title && this.open.has(target.targetId),
      );
      if (tab !== undefined && second === undefined && this.previews.has(preview)) {
        this.previews.set(preview, tab.targetId);
        this.tellPreview();
        return;
      }
    }
  }

  private tellPreview(): void {
    for (const listener of this.previewListeners) {
      listener();
    }
  }

  /** Puts a tab in front, as one is that a person goes to. */
  async activate(id: string): Promise<void> {
    await this.browser.send('Target.activateTarget', { targetId: id });
  }

  /** Calls `listener` whenever a print preview opened, and once it is known whose it is. */
  onPreview(listener: () => void): void {
    this.previewListeners.push(listener);
  }

  /**
   * Closes a tab as the driver closes one, whatever it waits for; its
   * page's `beforeunload` is not run.
   *
   * @returns whether it is gone; if not, it is given up.
   */
  close(id: string): Promise<boolean> {
    const tab = this.open.get(id);
    const under = this.closing.get(id);
    if (tab === undefined || under !== undefined) {
      return under ?? Promise.resolve(true);
    }
    const tell = () => this.browser.send('Target.closeTarget', { targetId: id });
    const work = closeTab(() => tell().then(() => tab.gone), tell).then((gone) => {
      this.closing.delete(id);
      if (!gone) {
        this.givenUp.add(id);
      }
      return gone;
    });
    this.closing.set(id, work);
    return work;
  }
}
