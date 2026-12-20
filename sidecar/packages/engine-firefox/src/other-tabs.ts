import type { BrowserContext, Page } from 'playwright-core';

/** A tab besides the open one, reported by the driver or not yet. */
export interface OtherTab {
  /** Whether the open tab opened it, or one that it opened did. */
  readonly own: boolean;
  /** Asks the browser to close it, whatever its page does. */
  close(): Promise<unknown>;
}

/** A tab as the driver's own side keeps it. */
interface KeptTab {
  readonly delegate: {
    /** The tab that opened it, if the driver still had that one. */
    readonly _opener?: { readonly _page: KeptTab } | null;
    closePage(runBeforeUnload: boolean): Promise<unknown>;
  };
}

interface KeptContext {
  possiblyUninitializedPages(): readonly KeptTab[];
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
            own: descends(tab, open),
            close: () => tab.delegate.closePage(false),
          }))
      : null;
  } catch {
    return null;
  }
}

/** What the driver keeps behind the object it handed out. */
function kept(of: object): unknown {
  return (of as { _connection: { toImpl(of: object): unknown } })._connection.toImpl(of);
}

function descends(tab: KeptTab, from: KeptTab): boolean {
  const opener = tab.delegate._opener?._page;
  return opener !== undefined && (opener === from || descends(opener, from));
}
