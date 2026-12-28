/**
 * Selectors a driver's own parser does not know and its browser does
 * (`*|a`, `div[title`; F701). Playwright, which both drivers are, reads CSS
 * itself before it asks the page, for selectors of its own; the engine
 * registered here gives a selector to the browser as it stands.
 */

/** What stands before a selector that the browser is to read itself. */
const BROWSER_ENGINE = 'browser-css';

/** Looks for elements as `document.querySelector` does, in the driver's isolated world. */
const BROWSER_ENGINE_SOURCE = `({
  query: (root, selector) => root.querySelector(selector),
  queryAll: (root, selector) => [...root.querySelectorAll(selector)],
})`;

/** What a driver says of a selector its own parser does not know. */
const UNKNOWN_TO_DRIVER = ' while parsing css selector ';

/** The registry of a driver, as far as it is used here. */
export interface DriverSelectors {
  register(
    name: string,
    script: { content: string },
    options: { contentScript: boolean },
  ): Promise<void>;
}

/**
 * Has a driver take what {@link forBrowser} names, once for the whole
 * process. Nothing of it reaches a page: it runs where the driver's own
 * looks for elements do.
 */
export const registerBrowserSelectors = (selectors: DriverSelectors): Promise<void> =>
  selectors.register(BROWSER_ENGINE, { content: BROWSER_ENGINE_SOURCE }, { contentScript: true });

/** A CSS selector for the driver to hand to the browser unread. */
export const forBrowser = (selector: string): string => `${BROWSER_ENGINE}=${selector}`;

/** Whether a driver failed because it cannot read a selector: it did nothing then. */
export const isUnknownToDriver = (thrown: unknown): boolean =>
  String(thrown).includes(UNKNOWN_TO_DRIVER);
