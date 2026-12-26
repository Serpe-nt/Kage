import { describe, expect, it } from 'vitest';

import { AnswerLog, type Made } from './answer-log.js';

const URL = 'https://www.example.org/log';
const HEAD = [
  { name: 'Date', value: 'Thu, 24 Dec 2026 07:17:28 GMT' },
  { name: 'ETag', value: '"1"' },
];

/** A log whose clock is set by hand. */
function log(kept?: number) {
  let now = 0;
  let id = 0;
  const answers = new AnswerLog(kept, () => now);
  return {
    answers,
    close: (at: number, tab: string) => {
      now = at;
      answers.heard({ method: 'Browser.detachedFromTarget', params: { sessionId: tab } });
    },
    /** A request that began at `from` and ended at `to`; without it, one still under way. */
    ask: (
      from: number,
      to: number | null,
      {
        url = URL,
        cached = false,
        head = HEAD,
        answered = true,
        failed = false,
        before = '',
        tab = 'a',
      } = {},
    ) => {
      const requestId = String((id += 1));
      now = from;
      answers.heard({
        sessionId: tab,
        method: 'Network.requestWillBeSent',
        params: { requestId, url, ...(before === '' ? {} : { redirectedFrom: before }) },
      });
      if (answered) {
        answers.heard({
          method: 'Network.responseReceived',
          params: {
            requestId,
            fromCache: cached,
            headers: head,
            timing: { startTime: from * 1000 },
          },
        });
      }
      if (to !== null) {
        now = to;
        answers.heard({
          method: failed ? 'Network.requestFailed' : 'Network.requestFinished',
          params: { requestId },
        });
      }
    },
  };
}
const made = (born: number, head = HEAD): Made => ({ born, head });
const LATER = [HEAD[0] ?? { name: '', value: '' }, { name: 'etag', value: '"2"' }];

describe('an entry of the browser’s cache', () => {
  it('is of the answer the site gave as it was made', () => {
    const { answers, ask } = log();
    ask(5000, 6000);
    expect(answers.isOf(`${URL}#part`, 5000, made(5500))).toBe(true);
    // It is made a moment after the answer ended, by a clock a little behind.
    expect(answers.isOf(URL, 5000, made(6030))).toBe(true);
    expect(answers.isOf(URL, 5000, made(4995))).toBe(true);
  });

  it('is of no answer it was there before, nor long after, nor of one with another head', () => {
    const { answers, ask } = log();
    ask(5000, 6000);
    expect(answers.isOf(URL, 5000, made(4000))).toBe(false);
    expect(answers.isOf(URL, 5000, made(7500))).toBe(false);
    expect(answers.isOf(URL, 5000, made(5500, LATER))).toBe(false);
    // Nobody knows when it was made, or which request is meant.
    expect(answers.isOf(URL, 5000, made(0))).toBe(false);
    expect(answers.isOf(URL, 5001, made(5500))).toBe(false);
    expect(answers.isOf(`${URL}?other`, 5000, made(5500))).toBe(false);
  });

  it('is what the cache answered with where it was there as the request began', () => {
    const { answers, ask } = log();
    ask(5000, 5010, { cached: true });
    expect(answers.isOf(URL, 5000, made(10))).toBe(true);
    expect(answers.isOf(URL, 5000, made(5005))).toBe(false);
    expect(answers.isOf(URL, 5000, made(10, LATER))).toBe(false);
  });

  it('is of neither where another of the same head was under way as it was made', () => {
    for (const other of [{}, { answered: false }, { failed: true }]) {
      const { answers, ask } = log();
      ask(5000, 6000);
      ask(5400, null, other);
      expect(answers.isOf(URL, 5000, made(5300))).toBe(true);
      expect(answers.isOf(URL, 5000, made(5500))).toBe(false);
    }
  });

  it('is told from those of another address, another head or the cache', () => {
    const { answers, ask } = log();
    ask(5000, 6000);
    ask(5100, 5900, { url: `${URL}?other` });
    ask(5200, 5900, { head: LATER });
    ask(5300, 5900, { cached: true });
    expect(answers.isOf(URL, 5000, made(5500))).toBe(true);
  });

  it('is not what the cache answered with where another may have taken its place since', () => {
    const { answers, ask } = log();
    ask(5000, 5010, { cached: true });
    ask(5100, 5110, { cached: true });
    expect(answers.isOf(URL, 5000, made(10))).toBe(true);
    ask(5200, 5300);
    expect(answers.isOf(URL, 5000, made(10))).toBe(false);
  });

  it('is what the cache answered with only where the site’s answer of that head made it', () => {
    const { answers, ask } = log();
    ask(1000, 1100);
    ask(5000, 5010, { cached: true });
    expect(answers.isOf(URL, 5000, made(1050))).toBe(true);
    // Another kept of the address: the right one is not finished, say.
    expect(answers.isOf(URL, 5000, made(500))).toBe(false);
    ask(6000, 6100);
    ask(9000, 9010, { cached: true });
    expect(answers.isOf(URL, 9000, made(1050))).toBe(false);
    expect(answers.isOf(URL, 9000, made(6050))).toBe(false);
    ask(10_000, 10_100, { head: LATER });
    ask(12_000, 12_010, { cached: true, head: LATER });
    expect(answers.isOf(URL, 12_000, made(10_050, LATER))).toBe(true);
  });

  it('is not what the cache answered with where the site’s answer before may have no file yet', () => {
    const { answers, ask } = log(4);
    ask(1000, 1100);
    ask(2099, 2110, { cached: true });
    expect(answers.isOf(URL, 2099, made(1050))).toBe(false);
    ask(2100, 2110, { cached: true });
    expect(answers.isOf(URL, 2100, made(1050))).toBe(true);
    // Whatever its head: it may have taken the place of what answered.
    ask(3000, null, { head: LATER });
    ask(9000, 9010, { cached: true });
    expect(answers.isOf(URL, 9000, made(1050))).toBe(false);
    // Nor once that one is forgotten.
    for (const at of [9100, 9200, 9300]) {
      ask(at, at + 10, { url: `${URL}?${String(at)}` });
    }
    ask(20_000, 20_010, { cached: true });
    expect(answers.isOf(URL, 20_000, made(1050))).toBe(false);
  });

  it('is of no answer where one that may have made it was forgotten', () => {
    const { answers, ask } = log(6);
    // Kept are the three latest of seven.
    ask(1000, 1100);
    ask(1200, null, { url: `${URL}?held` });
    for (const at of [1300, 1400]) {
      ask(at, at + 10, { url: `${URL}?${String(at)}` });
    }
    ask(1500, null);
    for (const at of [2000, 2050]) {
      ask(at, at + 40, { url: `${URL}?${String(at)}` });
    }
    expect(answers.isOf(URL, 1000, made(1050))).toBe(false);
    // The last of those may have made it up to a second after it ended.
    expect(answers.isOf(URL, 1500, made(2410))).toBe(false);
    expect(answers.isOf(URL, 1500, made(2411))).toBe(true);
    // The second may still, however long after.
    ask(9000, 9100, { url: `${URL}?held` });
    expect(answers.isOf(`${URL}?held`, 9000, made(9050))).toBe(false);
  });

  it('is of none any more once too many were forgotten under way', () => {
    const { answers, ask } = log(2);
    for (let at = 1000; at < 1010; at += 1) {
      ask(at, null, { url: `${URL}?${String(at)}` });
    }
    ask(5000, 5100);
    expect(answers.isOf(URL, 5000, made(5050))).toBe(false);
  });

  it('is not of a request whose tab was closed before it was made', () => {
    const { answers, ask, close } = log();
    ask(1000, null, { answered: false, tab: 'a' });
    ask(1100, null, { answered: false, tab: 'b' });
    close(2000, 'a');
    ask(9000, 9100);
    expect(answers.isOf(URL, 9000, made(9050))).toBe(false);
    close(9200, 'b');
    ask(12_000, 12_100);
    expect(answers.isOf(URL, 12_000, made(12_050))).toBe(true);
  });

  it('is of the last of several requests that were one', () => {
    const { answers, ask } = log();
    // The proxy asks for a login first, and the browser begins no other request for it.
    ask(5000, 5100, { head: [] });
    ask(5000, 6000, { before: '1' });
    expect(answers.isOf(URL, 5000, made(5500))).toBe(true);
  });

  it('is of nothing said without a request', () => {
    const { answers } = log();
    answers.heard({ method: 'Page.ready' });
    answers.heard({ method: 'Network.responseReceived', params: { requestId: '9' } });
    expect(answers.isOf(URL, 0, made(1))).toBe(false);
  });
});
