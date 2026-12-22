import { MAX_CONSOLE_TEXT_LENGTH } from '@kage/contract';
import { READ_TITLE, type DriverPage } from '@kage/engine-core';
import type { ConsoleMessage, Page } from 'playwright-core';
import { describe, expect, it } from 'vitest';

import { letGoOfError, letGoOfMessage, readInPage } from './page-reads.js';

/** The driver's page, as far as it is asked here. */
const driverPage = () => {
  const asked: string[] = [];
  const page = {
    evaluate: (expression: string) => {
      asked.push(expression);
      return Promise.resolve(
        expression === READ_TITLE ? 'read' : { text: 'a document', next: null },
      );
    },
    title: () => Promise.reject(new Error('the driver was asked for the title')),
    content: () => Promise.reject(new Error('the driver was asked for the document')),
    clearConsoleMessages: () => {
      asked.push('clear messages');
      return Promise.resolve();
    },
    clearPageErrors: () => {
      asked.push('clear errors');
      return Promise.resolve();
    },
  };
  return { page: page as unknown as Page, asked };
};

describe('readInPage', () => {
  it('has the title and the document read by expressions that cut them in the page', async () => {
    const { page, asked } = driverPage();
    readInPage(page);
    const driven: DriverPage = page;
    expect(await driven.title()).toBe('read');
    expect(await driven.content(1000)).toBe('a document');
    expect(asked).toEqual([READ_TITLE, expect.stringContaining('documentElement.outerHTML')]);
  });
});

describe('the driver’s own record of a tab’s log', () => {
  const long = 'm'.repeat(MAX_CONSOLE_TEXT_LENGTH + 1);

  it('ends with a message that is longer than the log keeps, by its text or its address', () => {
    const { page, asked } = driverPage();
    const messageOf = (previews: string[], url = '') =>
      ({
        text: () => previews.join(' '),
        location: () => ({ url }),
        args: () =>
          previews.map((preview) => ({
            toString: () => preview,
            dispose: () => {
              asked.push(`dispose ${preview.length}`);
              return Promise.resolve();
            },
          })),
      }) as unknown as ConsoleMessage;
    letGoOfMessage(page, messageOf(['short', 'JSHandle@object']));
    expect(asked).toEqual([]);
    letGoOfMessage(page, messageOf(['t'.repeat(201)]));
    expect(asked.splice(0)).toEqual(['dispose 201']);
    letGoOfMessage(page, messageOf(['short'], long));
    expect(asked.splice(0)).toEqual(['clear messages']);
    // An object's handle stays, however it prints: the browser would hear of its end.
    letGoOfMessage(page, messageOf([`JSHandle@<div class="${'c'.repeat(300)}">`, long]));
    expect(asked).toEqual(['clear messages', `dispose ${long.length}`]);
  });

  it('ends with an error that is longer than the log keeps', () => {
    const { page, asked } = driverPage();
    letGoOfError(page, new Error('short'));
    expect(asked).toEqual([]);
    letGoOfError(page, new Error(long));
    expect(asked).toEqual(['clear errors']);
  });
});
