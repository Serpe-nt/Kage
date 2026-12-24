import type { BrowserContext, Page } from 'playwright-core';

/** A tab besides the open one, reported by the driver or not yet. */
export interface OtherTab {
  /** Asks the browser to close it, whatever its page does. */
  close(): Promise<unknown>;
  /** The driver's own side of it, as {@link keptTab} names a tab the driver reported. */
  readonly kept: object;
  /**
   * Whether its first document may have begun: the browser told the driver
   * so, which is when the driver begins to report it. Where that cannot be
   * read, it may have.
   */
  readonly began: boolean;
}

/** A tab as the driver's own side keeps it. */
interface KeptTab {
  readonly delegate: {
    /** Whether the browser said the tab is ready, its first document begun. */
    readonly _reportedAsNew?: boolean;
    closePage(runBeforeUnload: boolean): Promise<unknown>;
  };
}

interface KeptContext {
  possiblyUninitializedPages(): readonly KeptTab[];
  /** The browser, which hears of every tab as Firefox opens it. */
  readonly _browser: {
    readonly session: {
      on(event: 'Browser.attachedToTarget', listener: (payload: Attached) => void): unknown;
    };
    readonly _ffPages: ReadonlyMap<string, { readonly _browserContext: unknown }>;
  };
}

/** What Firefox tells the driver of a tab it opened. */
interface Attached {
  readonly targetInfo: { readonly targetId: string };
}

/**
 * Every tab of the browser besides `current`, those the driver has not
 * reported included (F262); `null` where that cannot be known, and then
 * nothing may rely on it.
 *
 * The driver reports a tab (`pages()`, the `page` event) only once its first
 * document began, which a site that holds its answer back, or answers a
 * `204`, puts off for as long as it likes. The driver itself is told of every
 * tab as the browser opens it, before that tab asks for anything. Its public
 * face has no word for such a tab, and the requests it does report are no
 * measure: a tab may ask for nothing, or be there after its request failed.
 * So this reads the driver's own list, in the process the driver runs in; the
 * driver is pinned to one version, and the tests in a real browser fail where
 * another has no such list.
 */
export function otherTabs(context: BrowserContext, current: Page): readonly OtherTab[] | null {
  try {
    const open = kept(current) as KeptTab;
    const all = (kept(context) as KeptContext).possiblyUninitializedPages();
    return all.includes(open)
      ? all
          .filter((tab) => tab !== open)
          .map((tab) => ({
            close: () => tab.delegate.closePage(false),
            kept: tab,
            began: tab.delegate._reportedAsNew !== false,
          }))
      : null;
  } catch {
    return null;
  }
}

/**
 * Calls `listener` whenever Firefox opens a tab of `context`, as it tells
 * the driver, before the tab asks its site for anything (F280); the driver
 * reports the tab only once its first document began. Whether it can: `false`
 * where the driver has no such word, as {@link otherTabs} says.
 */
export function onTabOpened(context: BrowserContext, listener: () => void): boolean {
  try {
    const own = kept(context) as KeptContext;
    const { session, _ffPages: tabs } = own._browser;
    if (typeof session.on !== 'function' || typeof tabs.get !== 'function') {
      return false;
    }
    // The driver heard of it first: it keeps the tab by now.
    session.on('Browser.attachedToTarget', ({ targetInfo }) => {
      if (tabs.get(targetInfo.targetId)?._browserContext === own) {
        listener();
      }
    });
    return true;
  } catch {
    return false;
  }
}

/** The driver's own side of a tab it reported, as {@link OtherTab.kept} has it; `null` where that cannot be known. */
export function keptTab(page: Page): object | null {
  try {
    const tab = kept(page);
    return typeof tab === 'object' && tab !== null ? tab : null;
  } catch {
    return null;
  }
}

/**
 * The number Firefox gives a tab for as long as it is there, whatever process
 * it is in, which the driver names the tab's top frame by
 * (`mainframe-<browserId>`); `null` where that cannot be known.
 */
export function tabNumber(page: Page): number | null {
  try {
    const { _id: name } = (kept(page) as { mainFrame(): { readonly _id: string } }).mainFrame();
    const number = /^mainframe-(\d+)$/.exec(name)?.[1];
    return number === undefined ? null : Number(number);
  } catch {
    return null;
  }
}

/** What the driver keeps behind the object it handed out. */
function kept(of: object): unknown {
  return (of as { _connection: { toImpl(of: object): unknown } })._connection.toImpl(of);
}
