# ADR 0016: Run-time wraps of the pinned browser driver

Status: accepted by the owner on 2026-12-20, when they chose to fix F146 while
Kage runs and leave the driver's package untouched. It replaces the plan's
entry of 2026-11-03, "no patch of patchright-core, F146 a watch item", for
faults of this kind.

## Context

The Chromium engine drives Chrome through patchright, pinned to one version
(`docs/versions.md`). It is a fingerprint-critical package: what Chrome is
sent and what a page can see depend on it, so it moves only in a PR of its
own, after the checks that PR runs.

Now and then the pinned driver has a fault that Kage cannot accept: a
promise of the driver's that nobody waits for, to which the engine gives a
handler (F280), or a method that never ends once the page's renderer has crashed and that
holds the sidecar's only thread (F146). Up to now there were three ways to
handle such a fault, and each had a cost:

- **Wait for a new release.** The fault stays until upstream fixes it, and a
  bump of a fingerprint-critical package is a project of its own.
- **Patch the package** (`pnpm patch`). The installed driver then differs
  from the one published, every later bump has to carry the patch along, and
  the lockfile no longer names what runs.
- **Change Chrome's setup so that the fault is not reached**, for example a
  larger renderer stack. A page can see a change like that.

The engine already wraps two private methods of the driver while it runs
(F280, `driver-promise.ts`: `setRequestInterception`, and the page's
`extraHTTPHeaders`, through which the first is reached before the first
tab), and F146 needs the same kind of fix.

## Decision

Kage may wrap a private method of the pinned browser driver while it runs,
where the driver leaves a fault that Kage must not inherit. Every wrap:

- **is listed** in the driver's row of `docs/versions.md`, with the methods
  it wraps or reads and the file that does it;
- **changes only what the fault needs.** Everything else goes to the
  driver's own method unchanged, and nothing the browser is sent changes;
- **fails loudly where a name is missing.** It is installed when a
  browser's first tab exists, or before the launch where the driver meets
  the fault with that tab already (F280), and checks every private name it
  uses. If one
  is missing, the context does not open (`browser_launch_failed`), so the
  engine never runs half-cured;
- **is checked by every bump** of the driver. The bump checks that the names
  are still there, and runs the wrap's tests, which also show whether the
  wrap is still needed.

The package stays as it was published.

## Consequences

- A fault of the driver can be fixed within one PR, with tests at the
  engine's layer, and without moving a fingerprint-critical pin.
- The engine depends on private names of one version of the driver. A bump
  that renames them stops every Chromium context from opening until the wrap
  is adapted. That is intended: it fails before release, not in production.
- The list in `docs/versions.md` is part of every bump's checklist, next to
  the other checks there.

## Alternatives considered

- **`pnpm patch` of patchright-core.** Rejected: it changes what the
  lockfile installs, and every bump has to carry the patch along.
- **Keep the watchdog restart as the only cure** (the plan's entry of
  2026-11-03). Rejected: one such page costs a restart of the sidecar, with
  every one of its contexts, for each attempt.
- **A larger renderer stack, or other launch switches.** Rejected: a page
  can see them (ADR 0014).

## Addition of 2026-12-25: the page's focus from a click on

Kage also gives a command over the driver's own session of a tab
(`holdFocus` in `driver-crash.ts`): it has the driver let go of the focus it
holds for every page, for the time from a click until the page has the
browser's own focus again (`page-focus.ts`). This is no fault's cure and
wraps nothing, but it is sent where the decision above says that nothing the
browser is sent changes, so it is written down here. It has to be that
session: Chrome keeps this switch for each session apart, and one of Kage's
own would leave the driver's as it is. The names it reads are those
`endCrashedFrames` checks as a context opens. What a page hears from then on
is what the same Chrome tells it without a driver.
