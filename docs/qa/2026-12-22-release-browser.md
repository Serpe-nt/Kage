# Release review, the browser side, 2026-12-22

Commit under review: `66c5aafe` (`main` on 2026-12-22), against `v2.1.0`:
`sidecar/`, `crates/kage-browser`, and the parts of the spec, the ADRs and
the runbooks that describe them. The Dockerfiles of both sidecar images
did not change since `v2.1.0`. This is a review: nothing was fixed and no
code changed. The rest of `crates/` is the server review's; open items of
`docs/02-plan.md` are named by their F-number and not counted, and the
Firefox focus work (F282) is not on `main` and not part of this.

The changes were read first, all but the test helpers. What looked wrong was then tried with
small pages of our own in both real browsers (Chrome 155 and Camoufox 156,
the pinned builds) on their own displays, through the parity suite's local
test proxy, in one container (`kage-qa-browser`, from `kage-dev:m11`, 6
CPUs, 8 GB, a user that is not root). The proxy refuses every tunnel, so
no page could leave the machine. The tests called the engines
(`EngineContext`), not a running Kage: what Kage makes of an answer is by
reading. No suite was run whole, no real site, key or proxy was used, and
`KAGE_LIVE` was never set. Where a finding says "2.1.0", the same page ran
on a build of that tag in the same container.

**Result:** 4 findings: 1 high, 2 medium, 1 low; none critical; and 9
places where a document is behind the code, all low. The high and both
medium findings are in Firefox only; the low is in both engines. Two more
points, about how a visit looks to a site, are followed up on their own and
are not described here.

- **rel-02 (high; fixed by Serpe-nt/Kage#144, F300):** a flow's `wait_for`
  fails at once, saying the browser shows its error page, while the page is
  still there: after a link that redirects to an app (F273; it worked in
  2.1.0). Kage then runs the flow again and counts a server error against
  the site.
- **rel-01 (medium; fixed, F331):** a visit that answers a consent dialog
  and asks for a PDF fails where the answer's click opens a tab (F89 with
  F262).
- **F333 (medium; open):** a Firefox full-page screenshot of a page past
  the engine's ~32767 px surface limit fails the whole navigation and
  closes the context. By reading, 2.1.0 does the same.

**Release:** rel-01 (F331) and rel-02 (F300) were fixed after this review.
F333 (medium) and rel-04 (F332, low) are open. F333 is in 2.1.0 too, by
reading; rel-04 came with the consent answers (F89), which 2.1.0 has not.

Severities: *high*, a request that worked in 2.1.0 fails and other
callers can be held up by it; *medium*, a caller's request fails or a persona stands out on
some ordinary sites; *low*, rare, or no harm to a request.

## High

| Id | Finding | Where | How to see it | Observed, expected | Smallest fix |
|---|---|---|---|---|---|
| rel-02 (fixed, #144/F300) | Firefox: `wait_for` an element or an address fails at once after a navigation that failed and left the page where it was | `engine-core/src/session.ts:2378` (`showsErrorPage` takes `loadFailed` as proof) and `:2090` (set on every failed main document but one broken off) | A flow: `goto` a page; `click` a button that sets `location` to an address answering `302` with `Location: whatsapp://send?text=a` and adds `#late` after 2.5 s; `wait_for #late` | The step fails after 1 ms: "navigation_failed: the browser could not load whatsapp://…: it shows its own error page". It does not: the final result is the first page, with its title, and with `#late` in its document where the flow rested 3.5 s before the step, which failed all the same. 2 of 2. On 2.1.0 both flows succeed; Chrome succeeds on both versions. "Open in the app" links work this way. What Kage makes of it, by reading: `step_failure` (`kage-scheduler/src/executor.rs:378`) books it `connection_failed`, retryable, as a server error of the site, so the flow and its clicks are run again on another persona, and three in a row pause the site for every caller, for 30 s at first and up to 10 min. A plain `tel:` or `whatsapp:` link, a `204`, a file, a file that breaks off, a `blob:`, a refused `data:` and a form its page's policy forbids are fine | Where only `loadFailed` speaks for it, look at the document's own address before saying so, as the function does just below (`READ_DOCUMENT_URI`); or do not set `loadFailed` for a target that is no web address |

## Medium

| Id | Finding | Where | How to see it | Observed, expected | Smallest fix |
|---|---|---|---|---|---|
| rel-01 (fixed, F331) | Firefox: the click that answers a consent dialog opens a tab, and the visit's PDF fails the whole visit | `engine-firefox/src/context.ts:720` (`clicks`, "On its way in only: on the page itself a visit moves, scrolls and rests") and `:532` (`estrange`) | A page with a box of class `cookie-hinweis` whose "Alle ablehnen" also calls `window.open('/pop')`. `navigate`, direct entry, `behavior.consent` with `reject`, `capture.pdf` | The dialog is answered and the page read to its end, then `navigate` throws `internal`: "a tab nobody asked for was there, and may have printed". Nothing of the page comes back, and the browser is one to replace. 2 of 2: with a popup that answers, and with one whose site never does. The same visit without a PDF is fine; so is the same page by a `link` entry (that sets `clicks`), and Chrome. A site that opens something on a visitor's first click does this to every persona that has no answer kept there, so a retry with another persona meets it again. By reading, Kage makes it `provider_error` with the reason `sidecar_error`: retried, and nothing booked against the site. Expected: the tab is the request's own, as spec §10.6 has it "where a visit clicks its way in" | `clicks` is also true where `request.behavior?.consent` is set; and the sentence in §10.6 ("any other tab refuses the PDF of a navigation that clicks nothing") names the consent click. Checked on the fix with this page: the PDF comes with both popups, and with the one condition taken out again both visits fail as before |
| F333 (open; by reading also in 2.1.0) | Firefox: a full-page screenshot of a page taller than 32767 px fails the whole navigation and closes the context | `engine-firefox/src/context.ts:588` (`screenshot` passes `fullPage` on with no bound); `engine-core/src/session.ts:4569` (every failure but a page that does not answer is thrown on); the server closes a context after any unexpected failure (its test at `server/src/app.test.ts:633` says so) | `navigate` to a plain page 40000 px high, about 37 windows of 1080 px, with `capture.screenshot.full_page` | `500`, `internal`; the log has "Cannot take screenshot larger than 32767". Nothing of the page comes back, though it had loaded, and the next request to the context is a `404`. 3 of 3. At 32000 px the picture comes and the context lives. Chrome took a taller page whole. By reading, Kage books `sidecar_error`, retried (`kage-scheduler/src/executor.rs:2078`), and a retry in Firefox meets the same limit. Expected: the page comes back, with the picture cut at the limit or without it | Bound the height of the picture at 32767 px and say so in the result; or treat this failure as a missing picture, not a failed visit |

## Low

| Id | Finding | Where | Observed | Recommendation |
|---|---|---|---|---|
| rel-04 (F332) | The fallback by text presses a "Decline" that refuses no cookies | `engine-core/src/consent.ts:165` (`outermostOf`: any ancestor whose id, class or label contains a word) with bare phrases in `policies/consent-dialogs.yaml` (`decline`, `deny`, `reject`, `refuser`) and the words `cookie`, `privacy` | A box of class `cookie-club-invite` that says "Ada invites you to the Cookie Club", with "Decline" and "Join": both engines press "Decline" and report `answered`, platform `text`. ADR 0018 speaks of such a box only under `accept` ("the default refuses") | For a phrase of one general word, also ask that the box's text says `cookie` and has an accepting button beside it; or say in the ADR that the default can press such a button too |

## Documents behind the code (low)

Each was checked against the code by reading, the last one in both browsers.

| Document | Says | The code |
|---|---|---|
| `docs/runbooks/engine-chromium.md:104`, `docs/runbooks/engine-firefox.md:381` | Past the twelve spare keys, the further characters of a text are typed on one key lent at the press; not measured since | Since F229 the text's keys are lent again as it is typed (`x11/input.ts`, `Rotation`); spec §10.4 has it right, with the measurements |
| `docs/runbooks/engine-firefox.md:494` | A navigation waits the 10 s of a read for a body that stalls, beyond its own time | Until its own time is over, 250 ms at least and 10 s at most (F276; `session.ts:2438`, `:2465`) |
| `docs/runbooks/engine-firefox.md:475` | A load is stopped where "a flow's caller went away" | The caller of a navigation or a self-test too (F277; `server/src/app.ts:499`, `:630`) |
| `docs/runbooks/engine-chromium.md:458` | No read waits past the end of a flow | Nor past the end of a navigation or a self-test page (F273; `boundReads`) |
| `docs/01-spec.md:1942` | A key interval is drawn "as many times as it takes" | At most eight times, then the median (`behavior/typing.ts`, `drawInside`); the spec says so itself a little above |
| `docs/01-spec.md:4164` | Lists when a result has no `behavior.consent` | Leaves out a policy directory that recognises no dialog (`kage-scheduler/src/executor.rs`, `consent_options`) |
| `docs/runbooks/observability.md:181` | "those three families" | The sentence before now names four, with `kage_consent_dialogs_total` |
| `docs/01-spec.md:1769`, `docs/runbooks/engine-firefox.md:350` | A fresh tab's window is waited for up to 1.5 s | 1 s, after up to 0.5 s to list the windows there before (`x11/focus.ts`, `shown` and `adopt`); the log's `wait_ms` says 1000 |
| `docs/adr/0018-consent-dialogs-answered-by-hand.md`, "Not covered" | A dialog that reloads the page on the answer ends the behaviour | It went on in the new document in 4 of 4 runs, both engines: scrolled to the depth asked, with its dwell |

## Suspected, tried and not found

- **The raw body of a page whose patience ran out** (a capture then waits
  only 250 ms for it, F276): bodies of 1, 8 and 9 MB came whole in both
  engines, 15 MB in Chrome. Larger ones came as null, and just the same
  with that wait set to 10 s, so the wait is not the reason;
  2.1.0 gives null for them too (15 and 20 MB tried). Not tried on a
  machine under heavy load, where 250 ms could be too short.
- **A consent control that is `<a href="#">`** adds an entry to the tab's
  history. A crawl still finds its way back to the page with the next link
  and says so (`backs` 2), in both engines.
- **`window.print()` on the consent click** (Firefox, no PDF asked), **a
  popup of its own size and one that never answers** (both engines; in
  Firefox with no PDF asked): the visit goes on, no tab is left, and the wheel turns the page.
- **An answer that sends the tab to a page that comes 1.5 s later:** both
  engines name both documents and read the second. Firefox scrolls the
  first page meanwhile.
- **Firefox's window at the upgrade (F279):** a profile started three times
  as before the change and twice after it has the same inner height (831 at
  916) before and after. Only the second start was ever different.
- **A Firefox that dies between two requests** fails the next request and,
  unlike Chrome since F146, is not marked as one to replace. It was so in
  2.1.0; see the follow-up.
- **A sidecar of 2.1.0 under a new Kage** would refuse `behavior.consent`
  with `400`, as nothing compares contract versions. By reading only; the
  spec (§10.2) and the changelog say that both are upgraded together.

By reading alone, the ends of the new timers, listeners and display
connections, the bounds of every new field of the contract against what
fills it, and the guard's judgement of `documents` looked right.

## Not covered

Kage and the sidecar service together (the engines were called directly);
consent answers of real platforms (the fixtures are hand-written); frames
and closed shadow roots (ADR 0018 names them); a machine under load. Only
read, or left to the parity suite, which was not run: typing (F229, F270),
a load stopped before the next request in the same tab (F261, F277), a
caller that leaves, and the crash of a renderer (F146).

## Follow-ups that are older than 2.1.0

- A raw body of more than about 9 MB in Firefox and 15 MB in Chrome comes as
  null with nothing said of it (whole at 9 and 15 MB, null at 15 and 20).
- `engine-firefox`: mark the context as one to replace when the browser
  ends, as `engine-chromium/src/context.ts:240` does. Fixed since, for 2.2.0.
- Chrome: a click to a file whose download breaks off leaves the flow's
  reads waiting 10 s for it, and the flow fails as a timeout; Firefox goes
  on with its page.
- `KAGE_SIDECAR_CONTEXT_IDLE_MS`: both engine runbooks and
  `deploy/.env.example` say 120000, compose sets 360000.
- `docs/runbooks/engine-firefox.md:915` names contract 1.4.0; it is 1.11.0.
- ADR 0016 speaks of one wrapped private method of the driver and of a wrap
  at the first tab; two were wrapped already, one of them before the launch.
