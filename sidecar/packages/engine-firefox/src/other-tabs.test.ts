import type { BrowserContext, Page } from 'playwright-core';
import { describe, expect, it } from 'vitest';

import { otherTabs } from './other-tabs.js';

/** A tab as the driver keeps it, and what it was asked to do. */
class KeptTab {
  readonly asked: boolean[] = [];
  readonly delegate;
  constructor(opener?: KeptTab | null) {
    this.delegate = {
      _opener: opener == null ? opener : { _page: opener },
      closePage: (runBeforeUnload: boolean) => {
        this.asked.push(runBeforeUnload);
        return Promise.resolve();
      },
    };
  }
}

/** What the driver hands out of `behind`. */
const handed = (behind: object) =>
  ({ _connection: { toImpl: () => behind } }) as unknown as BrowserContext & Page;
const contextOf = (tabs: KeptTab[]) => handed({ possiblyUninitializedPages: () => tabs });

describe('the tabs of a browser besides the open one (F262)', () => {
  it('are all the driver keeps, and the open tab’s own those it led to', async () => {
    const open = new KeptTab(null);
    const popup = new KeptTab(open);
    const another = new KeptTab(null);
    const tabs = [
      open,
      popup,
      new KeptTab(popup),
      another,
      new KeptTab(another),
      // Its opener had closed.
      new KeptTab(undefined),
    ];
    const others = otherTabs(contextOf(tabs), handed(open));
    expect(others?.map((tab) => tab.own)).toEqual([true, true, false, false, false]);
    await others?.[0]?.close();
    // Its page is not asked whether it may go.
    expect(tabs.map((tab) => tab.asked)).toEqual([[], [false], [], [], [], []]);
  });

  it('are not known where the open tab is none of them, or the driver keeps no such list', () => {
    const open = new KeptTab();
    expect(otherTabs(contextOf([new KeptTab()]), handed(open))).toBeNull();
    expect(otherTabs(handed({}), handed(open))).toBeNull();
    expect(otherTabs({} as BrowserContext, handed(open))).toBeNull();
  });
});
