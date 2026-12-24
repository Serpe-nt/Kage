# ADR 0026: A flow that acted is not run again

Status: draft of 2026-12-24. The owner chose on 2026-12-24: "Never repeat
after a click": "Once the job has clicked or typed something, it ends with a
clear reason, and you decide whether to run it again. Jobs that have only
opened or read pages are still repeated automatically." It amends D42 and
[spec §16.6](../01-spec.md). Points 1 and 2 and the row of a restored backup
wait for the planner's answer.

## Context

D42 has a flow that met a wall run again from its first step by another
persona. The same happened after a timeout, a failed connection, an answer
of the sidecar that broke off, and where Kage's own server went away while
the flow ran. A flow that had sent a form sent it twice.

What had already been done about it guessed: from the steps the sidecar
reported, or from the reason a stored attempt ended with. Neither says
anything of a flow whose answer never came.

## Decision

1. **A step acts when it does what a visit of a page does not do by itself.**
   A visit loads its page, moves the pointer, scrolls and reads, and Kage
   repeats visits.

   | Acts | Does not act |
   |---|---|
   | `click`, `type`, `press` (any key), `select` | `goto`, `back`: they open a page |
   | | `scroll`, `hover`: a visit's own hand does the same |
   | | `wait_for`, `extract`, `screenshot`, `pdf`, `assert`: they read |

   Whether the persona's hand or the driver does it (`human`) makes no
   difference. What the persona does unasked, its idle hand included, is no
   step and never counts. A step acts from just before its first input: one
   whose element was never found has not acted.
2. **The mark is written before the first such input.** The sidecar comes to
   the step, says so in the flow's answer and waits; Kage writes
   `requests.acted_at`, while it holds the job, and lets the step go on. A
   step that is not let go on does nothing and fails when its time is over.
   So a flow whose end nobody knows has the mark if it can have acted.
3. **A flow with the mark is never run again, whatever ended it.**

   | What ended it | With the mark | Without |
   |---|---|---|
   | a wall, a timeout, a failed connection | ends | another attempt, as for a page |
   | the sidecar gone, or its answer broken off | ends | another attempt |
   | a server that stopped or died, a lease that ran out | ends when the job is taken up again | is begun again |
   | its items or its result could not be written | ends | is begun again |
   | a restored backup that holds the mark | ends | is begun again |

4. **It says so.** The result keeps the outcome that stopped the flow
   (`captcha`, `timeout`, `provider_error`) and has the reason `flow_acted`.
   The attempt keeps its own reason. `flow_interrupted` is gone.
5. **An attempt says whether it was the last** (`attempts.is_final`). A
   request taken up again without a result ends by that word when the
   attempt failed for good (F455). A page that was read and whose result was
   lost is asked for again, and so is a flow that only read: nobody has what
   it read.

## What was not chosen

- **Running it again and saying so.** The second order is placed by then.
- **A switch per job.** The caller who wants it again sends the job again.
- **The mark before the whole script is sent.** It needs no word from the
  sidecar, but then every flow with a click in it counts as having acted
  while its first page still loads, a wall on that page included.

## What follows

- A flow that met a wall after its first click fails where another persona
  might have come through. That is the price, and the owner's choice.
- Before the first acting step of a flow the hand waits for one write to the
  database, once.
- A backup taken before the mark was written does not know of it.
