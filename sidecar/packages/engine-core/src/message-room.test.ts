import { PassThrough } from 'node:stream';

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { MessageRoom } from './message-room.js';

const LIMITS = { together: 100, small: 10, silentMs: 1000 };

/** Browsers in one room, and which of their pipes wait. */
function browsers(count: number) {
  const room = new MessageRoom(LIMITS);
  const all = Array.from({ length: count }, () => {
    const pipe = new PassThrough();
    return { pipe, place: room.enter(pipe) };
  });
  const send = (...bytes: number[]) => {
    bytes.forEach((has, at) => all[at]?.place.has(has));
  };
  return { all, send, waiting: () => all.map(({ pipe }) => pipe.isPaused()) };
}

describe('the room of all browsers’ messages', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('holds back none while they are within the limit together, nor one alone, nor a small one', () => {
    const { all, send, waiting } = browsers(3);
    send(50, 50);
    expect(waiting()).toEqual([false, false, false]);
    send(0, 150, 10);
    expect(waiting()).toEqual([false, false, false]);
    send(30);
    // The small one goes on beside the longest.
    expect(waiting()).toEqual([true, false, false]);
    expect(all).toHaveLength(3);
  });

  it('reads the longest on to its end, then who waited longest, then all', () => {
    const { send, waiting } = browsers(3);
    send(30, 60, 20);
    expect(waiting()).toEqual([true, false, true]);
    // Not again another one as they grow.
    send(30, 70, 20);
    expect(waiting()).toEqual([true, false, true]);
    // It ended, and the rest is within the limit.
    send(30, 0, 20);
    expect(waiting()).toEqual([false, false, false]);
    send(95, 0, 20);
    expect(waiting()).toEqual([false, false, true]);
    send(95, 90, 20);
    expect(waiting()).toEqual([false, true, true]);
    send(0, 90, 20);
    // The third waited before the second.
    expect(waiting()).toEqual([false, true, false]);
    send(0, 90, 0);
    expect(waiting()).toEqual([false, false, false]);
  });

  it('passes the turn on where the one that has it sends nothing for long, in a round', () => {
    const { send, waiting } = browsers(3);
    send(60, 50, 40);
    expect(waiting()).toEqual([false, true, true]);
    vi.advanceTimersByTime(900);
    send(61);
    vi.advanceTimersByTime(900);
    expect(waiting()).toEqual([false, true, true]);
    vi.advanceTimersByTime(100);
    expect(waiting()).toEqual([true, false, true]);
    vi.advanceTimersByTime(1000);
    expect(waiting()).toEqual([true, true, false]);
    vi.advanceTimersByTime(1000);
    expect(waiting()).toEqual([false, true, true]);
    send(0, 50, 40);
    expect(waiting()).toEqual([false, false, false]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('is left for good, by one that waits and by one the others wait for', () => {
    const { all, send, waiting } = browsers(3);
    send(60, 50, 40);
    all[1]?.place.leave();
    // Two are left with the limit exactly.
    expect(waiting()).toEqual([false, false, false]);
    all[1]?.place.has(500);
    all[1]?.place.leave();
    expect(waiting()).toEqual([false, false, false]);
    send(90);
    expect(waiting()).toEqual([false, false, true]);
    all[0]?.place.leave();
    expect(waiting()).toEqual([false, false, false]);
    expect(vi.getTimerCount()).toBe(0);
  });
});
