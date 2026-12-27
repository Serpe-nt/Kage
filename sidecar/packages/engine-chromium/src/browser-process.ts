import type { ChildProcess } from 'node:child_process';
import { subscribe, unsubscribe } from 'node:diagnostics_channel';

import { EngineError } from '@kage/engine-core';

/** Node's own channel that names every child process as it is made. */
const CHANNEL = 'child_process';

/**
 * How long the driver has to say itself why the browser did not start, once
 * the process ended: it knows more of it than its exit status. It is also
 * long enough for the driver to start the browser again, which it does
 * where the loader of the C library failed.
 */
const LAST_WORDS_MS = 1000;

/**
 * The browser's process while the engine makes a browser ready (F285).
 *
 * The driver does not always notice that the browser ended before it was
 * ready: patchright-core 1.63.0 then waits for its first page to be
 * initialized, or to have loaded, until the launch's timeout is over (60 s).
 * It hands out the process only with the browser, so the process is found by
 * Node's channel for child processes, by the one argument no other process
 * has: the profile directory. Nothing of the driver, of what it starts or
 * of what the browser is sent changes.
 *
 * Were the channel to go silent, or to say something else, a start would be
 * as long as the driver makes it, as before. A test holds it to its word.
 */
export class BrowserProcess {
  /** What its process ended with before it was ready; `null` while it runs, or where a signal ended it. */
  exitCode: number | null = null;
  private child: ChildProcess | null = null;
  private bound: NodeJS.Timeout | null = null;
  private limit: NodeJS.Timeout | null = null;
  private fail: (error: Error) => void = () => undefined;
  private readonly ended = new Promise<never>((_resolve, reject) => {
    this.fail = reject;
  });

  /**
   * Watches from now on, until {@link release}.
   *
   * @param argument the argument only this browser is started with.
   * @param lastWordsMs injectable for tests.
   */
  constructor(
    private readonly argument: string,
    private readonly lastWordsMs: number = LAST_WORDS_MS,
  ) {
    // It is only of interest to what waits for it.
    this.ended.catch(() => undefined);
    subscribe(CHANNEL, this.made);
  }

  /**
   * What `work` comes to, or a failure soon after the process ended.
   *
   * @throws {EngineError} `browser_launch_failed` when it ended and `work`
   *   did not say so itself.
   */
  orEnd<T>(work: Promise<T>): Promise<T> {
    return Promise.race([work, this.ended]);
  }

  /**
   * Fails what waits for the browser once `limitMs` are over from now: one
   * that runs and answers nothing never ends by itself.
   */
  readyWithin(limitMs: number): void {
    this.limit = setTimeout(() => {
      this.fail(
        new EngineError(
          'browser_launch_failed',
          `Chrome did not start: it had not opened its first tab after ${String(limitMs)} ms`,
        ),
      );
    }, limitMs);
  }

  /** Watches no more: the browser is ready, or given up. */
  release(): void {
    unsubscribe(CHANNEL, this.made);
    clearTimeout(this.limit ?? undefined);
    this.child = null;
    this.forget();
  }

  private readonly made = (message: unknown): void => {
    const child = (message as { readonly process?: ChildProcess }).process;
    // It is named as it is made; its arguments are there once the call that
    // makes it returned, and it cannot end before that.
    queueMicrotask(() => {
      const given: readonly string[] | undefined = child?.spawnargs;
      if (child === undefined || given?.includes(this.argument) !== true) {
        return;
      }
      this.child = child;
      this.forget();
      child.once('exit', (code, signal) => {
        // Not one that another took the place of, nor after the release.
        if (this.child === child) {
          this.exitCode = code;
          this.bound = setTimeout(() => {
            this.fail(
              new EngineError(
                'browser_launch_failed',
                `Chrome did not start: its process ended with ${String(signal ?? code)} before it was ready`,
              ),
            );
          }, this.lastWordsMs);
        }
      });
    });
  };

  private forget(): void {
    if (this.bound !== null) {
      clearTimeout(this.bound);
      this.bound = null;
    }
  }
}
