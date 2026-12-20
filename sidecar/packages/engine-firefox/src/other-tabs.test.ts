import { EventEmitter } from 'node:events';

import type { BrowserContext, Page } from 'playwright-core';
import { describe, expect, it } from 'vitest';

import { keptTab, onTabOpened, otherTabs } from './other-tabs.js';

/** A tab as the driver keeps it, and what it was asked to do. */
class KeptTab {
  readonly asked: boolean[] = [];
  readonly delegate;
  constructor(opener?: KeptTab | null) {
    this.delegate = {
      _opener: opener == null ? opener : { _page: opener },
      _reportedAsNew: opener !== undefined,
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
    // Only the last one's first document has not begun.
    expect(others?.map((tab) => tab.began)).toEqual([true, true, true, true, false]);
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

  it("name the driver's own side of a tab it handed out, and nothing where there is none", () => {
    const tab = new KeptTab();
    expect(keptTab(handed(tab))).toBe(tab);
    expect(keptTab({} as Page)).toBeNull();
  });
});

describe('the tabs Firefox opens, as it tells the driver (F280)', () => {
  it('are told of as they open, those of the context only, after the driver keeps them', () => {
    const session = new EventEmitter();
    const pages = new Map<string, { _browserContext: unknown }>();
    const own = { _browser: { session, _ffPages: pages } };
    const heard: string[] = [];
    expect(onTabOpened(handed(own), () => heard.push('opened'))).toBe(true);
    const attach = (targetId: string, context: unknown) => {
      // The driver's own listener came first.
      pages.set(targetId, { _browserContext: context });
      session.emit('Browser.attachedToTarget', { targetInfo: { targetId } });
    };
    attach('a', own);
    attach('b', {});
    session.emit('Browser.attachedToTarget', { targetInfo: { targetId: 'c' } });
    expect(heard).toEqual(['opened']);
  });

  it('cannot be heard of where the driver has no such word', () => {
    expect(onTabOpened(handed({}), () => undefined)).toBe(false);
    expect(
      onTabOpened(handed({ _browser: { session: {}, _ffPages: new Map() } }), () => undefined),
    ).toBe(false);
    expect(onTabOpened({} as BrowserContext, () => undefined)).toBe(false);
  });
});
