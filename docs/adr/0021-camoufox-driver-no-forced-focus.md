# ADR 0021: The pinned Camoufox runs without its driver's forced focus

Status: accepted on 2026-12-21 by the owner (D59; F282: "Patch it, own PR";
the option read "Remove the two lines at install (setup script, Firefox
Dockerfile, new pinned omni.ja SHA in host.ts and versions.md), with ADR
0021 citing ADR 0010's earlier Juggler patch"), and extended on 2026-12-22
by one added statement ("Add the statement"; the option read "Three driver
lines changed instead of two, recorded in ADR 0021. It merges only if the
full tests and a review pass and the events still match stock Firefox;
otherwise I come back to you."). Any other change of the driver is a new
question to the owner. It does not change the pin of ADR 0011: the build
is still `v156.0.1-beta.39`, fetched by URL and checksum. It changes what
the engine runs of it, by 252 bytes.

## Context

QA round G (F282, #127's review) found that a Firefox flow's page heard
nothing of a tab in front of it: no `blur`, no `visibilitychange`, and
`document.hasFocus()` stayed `true` with the page `visible` all along. As
the persona came back it heard one `focus`, at the document. Chrome's page
is told as little (the driver has it believe that it never lost the
focus); the owner chose to match a person's Firefox.

The reference was measured on the gate's container, with Xvfb, with and
without a window manager (openbox): a stock Firefox 156.0.1 (Mozilla's
Linux build, checked against its `SHA256SUMS`) that nothing drives,
started with the fixture's page on its command line, and a person's hand
through the X server's test input (`xdotool`). Three ways away and back:
another tab (Ctrl+T, Ctrl+PageUp), a tab the page opened whose site does
not answer, and one answered after 300 ms. Each time the page heard:

- at the press, a `blur` at the pressed element, the document and the
  window, and `hasFocus()` turned `false`;
- some 300 ms later a `visibilitychange` to `hidden`;
- on the way back a `visibilitychange` to `visible`, then a `focus` at the
  document, the window and the element, and `hasFocus()` `true`.

Camoufox started the same way, with nothing attached, heard none of it.
The cause is in its driver, Juggler, which the build registers as it
starts whether or not anything connects: `modules/juggler/content/main.js`
sets `docShell.overrideHasFocus = true` and `docShell.forceActiveState =
true` on every top-level page. With exactly these two statements out,
Camoufox heard what stock Firefox heard, in every case, with and without a
window manager, and driven by the engine as well. Taking out
`forceAppWindowActive` (`TargetRegistry.js`) as well changed nothing; it
stays.

**A window the page opens.** With only the two statements out, three parity
cases failed: a page did not get its focus back from a window of its own
size it had opened (F281), and the flow's step failed. Firefox's focus log
(`MOZ_LOG=Focus:5`) shows why. Camoufox's own binary counts a window that
just opened as the active one (`In Active Window: 1`; a stock 156 says 0
until a window manager makes it so). Its page therefore takes the focus
although the window before was never lowered, and that window forgets which
element had the focus in it: raising it and giving it the X focus gives
the focus to nothing. The forced focus had hidden this. It is not the
driver's doing: a build without the two statements and without
`forceAppWindowActive` does the same.

With a window manager (openbox) a stock Firefox 156 tells the page of a
window of its own size, one a person goes back from and one that closes
itself (at once, after 50 ms and after 900 ms): at the press a `blur` at the pressed element, the
document and the window, and on the way back a `focus` at the document,
the window and the element, each once, with no `visibilitychange`.

## Options

- **A. Take the two statements out at install**, as ADR 0010 did with four
  statements of the 152 build: a tool, two checksums, the engine refusing
  any other archive.
- **B. Leave it documented.** The page reads a focus and a visibility that
  are not true, on 60 % of personas in the default mix (spec §6.1).
- **C. Wait for upstream.** No Camoufox build drops the two lines; they
  exist because Playwright's own tests want pages active in the
  background.

For the window, once the two statements were out:

- **D. Add one statement to the driver**, `this._linkedBrowser.focus()`, to
  the function that puts a tab in front, as its `newPage` has it already.
- **E. Drop the change of the focus altogether** (B).

## Decision

A and D, in a pull request of their own, apart from the other window fixes
(F271, F279, F281, F287).

`scripts/patch-camoufox-juggler.mjs` applies it. `omni.ja` is a zip
archive and both entries are stored in it uncompressed, so nothing is
repacked. In `modules/juggler/content/main.js` the two statements are
replaced by statements of the same length that do nothing (`void 0;`, each
with a comment that names Kage). In `modules/juggler/TargetRegistry.js`
the comment above `activateAndRun`'s work is shortened, and
`this._linkedBrowser.focus();` takes the room, right after
`this._window.focus();`. Every offset in the archive stays, and each
entry's CRC-32 is written anew in its two places. 252 of the archive's
bytes differ. The tool turns exactly one archive into exactly one result
and refuses any other input:

| | SHA-256 of `omni.ja` |
|---|---|
| as the release ships it | `85848ad445652be44f7b11186b14b7d52c381c269419738c0a2ec2dcff7675bc` |
| with the change | `6d572c8182c693f2f8e454c34c76e2fb941674c9afbd87b71522cdda796b5d64` |

Both are pinned in `deploy/docker/sidecar.Dockerfile`
(`CAMOUFOX_OMNI_SHA256`, `CAMOUFOX_OMNI_PATCHED_SHA256`) and listed in
`docs/versions.md`; `host.ts` names the second. The image build and
`scripts/setup-camoufox.sh` run the tool (the script also changes a build
installed before, in place), so tests, CI and the image run the same
bytes, and the engine refuses any other archive at start, the released one
included.

`activateAndRun` has four callers, all in the driver's `PageHandler.js`:
`Page.bringToFront`, `Page.reload`, the driver's own mouse events and its
wheel. A screenshot and typed text do not call it, and the persona's hand
works through the X server. So the statement also runs before a press, a
move or a wheel of the driver's (`human: false`). The page's active element
keeps its focus through all of them, and the page hears the same events
with the statement and without it: one `focus` at the field it works in
(parity: a hand's click and text, then a driver's click, hover and wheel, a
screenshot, and a key alone, which still reaches the field; a reload was
measured by hand).

Three things followed from the focus being real, all measured:

- **The first page is a tab the driver opens.** The window the browser
  starts with has the keyboard focus in its address bar, so a page loaded
  there read `hasFocus()` `false` until it was clicked; a tab the driver
  opens has it in the page (Juggler's `newPage` focuses the tab's
  browser), as a person's page has it after the address and Enter. The
  engine opens the context's first page that way and closes the start's
  blank tab, before any site is asked for.
- **The engine puts the page in front again while it has no focus.** The
  page of a window that opens takes the focus some 55 ms after the window
  is shown, so a persona that goes back before that loses it once more,
  and nothing brings it back. While the page says that it has no focus,
  the engine puts it in front again after every fourth look (some 200 ms),
  three times a go at most, each bounded by 1 s. A go at a tab the browser
  reported begins no look and puts nothing in front after 5 s, the first
  time in front included; the one after an empty tab waits 1 s for the
  first. (A read of the page has its own bound, 10 s.) A report of the
  browser and the step that runs may each have a go. For a reported tab the
  time is the engine's, not taken from the step's, as before (F184); after
  an empty tab it is the step's (F280). A
  page that still has no focus then ends the step with the error it had
  before (`… stays in front of the flow's page`), and a go whose flow is
  over puts nothing in front. The page is put in front again only where it
  just said that it has no focus, and hears of its focus once.
  Without this, two of the three window cases failed in some runs; without
  the statement, all three failed in every run, however often the page was
  put in front.
- **A profile's startup cache is removed when the archive changed**, as ADR
  0010 had it. Firefox keeps the compiled scripts of its own code in the
  profile and trusts them while the build's version and place stay the
  same. A profile first started under the released archive ran the changed
  `main.js` at its next start, but the old `TargetRegistry.js` at every
  start until its `startupCache` was removed. The profile notes the
  archive it last started under (`omni.sha256`, beside `user-data`), and
  the engine removes the cache where that is another one or none. The note
  cannot lie in the cache: Firefox clears it out. So an operator who goes
  back to a release before this one removes the notes
  (`docs/runbooks/upgrading-an-engine.md`).

## Consequences

- A Firefox page hears that another tab is in front of it and that the
  persona is back as in a person's Firefox (spec §10.5); a page nobody
  touched reads `hasFocus()` `true` and `visible` from its first script.
  The parity suite holds both, and the empty-tab look's case fails on the
  released archive.
- A page hears of a window of its own size what a stock Firefox under a
  window manager tells it: one `blur` and one `focus` each, for a window
  the persona goes back from and for one that closes itself, at once or
  900 ms later, by when the persona is back already and the page hears
  nothing more. The parity suite counts them, and those of a tab.
- One difference is left. A window that closes the moment it loads can be
  gone before its page took the focus, and the page that opened it then
  hears nothing of it, as it never lost the focus. It was seen once in
  about 45 openings, with six suites at once on the machine; a stock
  Firefox under a window manager told of the window in all 40, 16 of them
  under pressure (so few cannot rule out that it does so as rarely).
- The engine's own waits that ask the page whether it has the focus
  (`PageSession.focused`, F184 and F280) now read the real focus on
  Firefox; they did read a constant `true` before.
- Background tabs are throttled as in Firefox: a page behind another tab
  runs its timers as a hidden page does. A step that acts waits for its
  page to be in front (§10.5), and the look at an empty tab ends within
  2 s; the parity suite runs on the changed build.
- Kage runs a browser build that differs from upstream's release by three
  statements. The difference is reproducible from the release archive
  with a tool in this repository, and the result is pinned.
- At the next Camoufox bump the tool refuses the new archive, which is
  the reminder to look at the new build's `main.js` and `activateAndRun`:
  adapt the tool and
  its two checksums, or delete them where upstream no longer forces the
  focus (`docs/runbooks/engine-firefox.md`, "Moving to a new Camoufox
  build").
- Chrome is unchanged: its page is still told only of the pointer while a
  tab is in front of it (spec §10.5). That is the driver's emulation of
  the focus and a matter of its own.
- Every machine and container that installed the build before runs
  `just setup-camoufox` again (CI's does on every run); an image is built
  anew.
