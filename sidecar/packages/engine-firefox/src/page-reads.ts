import { MAX_CONSOLE_TEXT_LENGTH } from '@kage/contract';
import { READ_TITLE, readDocument, type DriverPage } from '@kage/engine-core';
import type { ConsoleMessage, Page } from 'playwright-core';

/** How the driver prints an object of the page, whose handle the browser would hear the end of. */
const OBJECT = 'JSHandle@';
/** Longer than the driver prints any object, an element with its attributes included. */
const LONGEST_OBJECT = 2000;
/** Longest text of a console call whose handle the driver may keep. */
const KEPT_ARGUMENT = 200;

/**
 * Has the driver's page read its title and its document by the expressions
 * both engines share, where every other read runs: in a world of the
 * browser's that the page cannot look into. The page stays the driver's own
 * object, by which its tabs are told apart.
 */
export function readInPage(page: Page): void {
  const reads: Pick<DriverPage, 'title' | 'content'> = {
    title: () => page.evaluate<string>(READ_TITLE),
    content: (maxBytes, signal) =>
      readDocument((expression) => page.evaluate(expression), maxBytes, signal),
  };
  Object.assign(page, reads);
}

/**
 * Ends the driver's own record of a console message once the context's log
 * has it: the handles of the texts it was called with, and the tab's list
 * of messages where one is longer than the log keeps. The browser is asked
 * nothing: a text has no object there.
 */
export function letGoOfMessage(page: Page, message: ConsoleMessage): void {
  if (message.text().length + message.location().url.length > MAX_CONSOLE_TEXT_LENGTH) {
    page.clearConsoleMessages().catch(() => undefined);
  }
  for (const argument of message.args()) {
    // eslint-disable-next-line @typescript-eslint/no-base-to-string -- a handle prints the value it stands for
    const printed = String(argument);
    const object = printed.startsWith(OBJECT) && printed.length <= LONGEST_OBJECT;
    if (printed.length > KEPT_ARGUMENT && !object) {
      argument.dispose().catch(() => undefined);
    }
  }
}

/** As {@link letGoOfMessage}, for an uncaught error of the page. */
export function letGoOfError(page: Page, error: Error): void {
  if (error.message.length + (error.stack?.length ?? 0) > MAX_CONSOLE_TEXT_LENGTH) {
    page.clearPageErrors().catch(() => undefined);
  }
}
