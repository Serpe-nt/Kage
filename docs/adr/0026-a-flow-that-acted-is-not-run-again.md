# ADR 0026: A flow that acted is not run again

Status: accepted (2026-12-24). The owner chose on 2026-12-24: "Never repeat
after a click": "Once the job has clicked or typed something, it ends with a
clear reason, and you decide whether to run it again. Jobs that have only
opened or read pages are still repeated automatically." It is decision D63,
amends D42 and changes [spec §10.5 and §16.6](../01-spec.md).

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
   `requests.acted_at`, while it holds the job, and lets the step go on. The
   sidecar asks after everything that waits for the page, directly before
   the hand moves, and once per flow. It waits 10 s, or what the step has
   left where that is less. A step that is not let go on in that time sends
   nothing and fails with `flow_not_permitted`; where Kage comes too late it
   takes its mark back, and the flow may be run again. Where it cannot tell,
   the mark stays. So a flow whose end nobody knows has the mark if it can
   have acted. A step with `human: false` asks once its element is in the
   page; the driver then still waits for it to show and to be enabled, so
   that such a flow can have the mark and have sent nothing.
3. **A flow with the mark is never run again, whatever ended it.**

   | What ended it | With the mark | Without |
   |---|---|---|
   | a wall, a timeout, a failed connection | ends | another attempt, as for a page |
   | the sidecar gone, or its answer broken off | ends | another attempt |
   | a server that stopped or died, a lease that ran out | ends when the job is taken up again | is begun again |
   | its result could not be written | ends | is begun again, unless its last attempt had failed for good (point 5) |
   | its items could not be written, its result was | ends by its result | ends by its result |

   Another attempt is made, and a flow begun again, only while a try is left:
   a flow in a session, or one with `max_retries: 0`, has one.

   The mark only forbids. What is repeated at all stays as it was: a step
   that failed on a page that is no wall is the script's failure and is not
   run again, whether it had acted or not. Nor is a flow in a session run
   again after a wall.
4. **It says so.** Where the flow would have been run again but for the
   mark, the result keeps the outcome that stopped it (`captcha`, `timeout`,
   `provider_error`) and has the reason `flow_acted`. The attempt keeps its
   own reason. A flow that ends for good anyway (a step that failed, a tab
   that closed) says why as before. `flow_interrupted` is gone.
5. **An attempt says whether it was the last** (`attempts.is_final`). A
   request taken up again without a result ends by that word when the
   attempt failed for good (F455). A page that was read and whose result was
   lost is asked for again, and so is a flow that only read: nobody has what
   it read. With no try left it ends `interrupted`. (Until now every such flow
   did, F374.)
6. **A restored backup knows nothing of what came after it.** A flow that is
   open in it may have acted since, mark or none. `kage job end-flows`, run
   before the server starts, ends every open flow whose script can act with
   the reason `backup_restored`; `--dry-run` says which. Everything else goes
   on. It is the operator's to run: Kage cannot tell that a database was
   restored.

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
  database, once. Where the database does not answer, the flow does not act.
- `flow_not_permitted` in an attempt says that Kage was slow, not the site.
