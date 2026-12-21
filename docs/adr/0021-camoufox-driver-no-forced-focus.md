# ADR 0021: The pinned Camoufox runs without its driver's forced focus

Status: accepted on 2026-12-21 by the owner (D59; F282: "Patch it, own PR";
the option read "Remove the two lines at install (setup script, Firefox
Dockerfile, new pinned omni.ja SHA in host.ts and versions.md), with ADR
0021 citing ADR 0010's earlier Juggler patch"). It does not change the
pin of ADR 0011: the build is still `v156.0.1-beta.39`, fetched by URL and
checksum. It changes what the engine runs of it, by 69 bytes.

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

## Options

- **A. Take the two statements out at install**, as ADR 0010 did with four
  statements of the 152 build: a tool, two checksums, the engine refusing
  any other archive.
- **B. Leave it documented.** The page reads a focus and a visibility that
  are not true, on 60 % of personas in the default mix (spec §6.1).
- **C. Wait for upstream.** No Camoufox build drops the two lines; they
  exist because Playwright's own tests want pages active in the
  background.

## Decision

A, in a pull request of its own, apart from the other window fixes
(F271, F279, F281, F287).

`scripts/patch-camoufox-juggler.mjs` applies it. `omni.ja` is a zip
archive and `main.js` is stored in it uncompressed, so nothing is
repacked: the two statements are replaced by statements of the same length
that do nothing (`void 0;`, each with a comment that names Kage), every
offset in the archive stays, and the entry's CRC-32 is written anew in its
two places. 69 of the archive's bytes differ. The tool turns exactly one
archive into exactly one result and refuses any other input:

| | SHA-256 of `omni.ja` |
|---|---|
| as the release ships it | `85848ad445652be44f7b11186b14b7d52c381c269419738c0a2ec2dcff7675bc` |
| with the change | `91eef5021af9cf207781197e572243e5daee491c74ed9d669f687cf862924e57` |

Both are pinned in `deploy/docker/sidecar.Dockerfile`
(`CAMOUFOX_OMNI_SHA256`, `CAMOUFOX_OMNI_PATCHED_SHA256`) and listed in
`docs/versions.md`; `host.ts` names the second. The image build and
`scripts/setup-camoufox.sh` run the tool (the script also changes a build
installed before, in place), so tests, CI and the image run the same
bytes, and the engine refuses any other archive at start, the released one
included.

Two things followed from the focus being real, both measured:

- **The first page is a tab the driver opens.** The window the browser
  starts with has the keyboard focus in its address bar, so a page loaded
  there read `hasFocus()` `false` until it was clicked; a tab the driver
  opens has it in the page (Juggler's `newPage` focuses the tab's
  browser), as a person's page has it after the address and Enter. The
  engine opens the context's first page that way and closes the start's
  blank tab, before any site is asked for.
- **A profile's startup cache needs nothing.** Unlike ADR 0010's change
  (to a script the driver loads as a subscript), a profile first started
  under the released archive ran the changed `main.js` at its next start
  under the changed one, its `startupCache` kept: the events were those of
  a profile whose cache was removed. No note of the archive is kept.

## Consequences

- A Firefox page hears that another tab is in front of it and that the
  persona is back as in a person's Firefox (spec §10.5); a page nobody
  touched reads `hasFocus()` `true` and `visible` from its first script.
  The parity suite holds both, and the empty-tab look's case fails on the
  released archive.
- The engine's own waits that ask the page whether it has the focus
  (`PageSession.focused`, F184 and F280) now read the real focus on
  Firefox; they did read a constant `true` before.
- Background tabs are throttled as in Firefox: a page behind another tab
  runs its timers as a hidden page does. A step that acts waits for its
  page to be in front (§10.5), and the look at an empty tab ends within
  2 s; the parity suite runs on the changed build.
- Kage runs a browser build that differs from upstream's release by two
  statements. The difference is reproducible from the release archive
  with a tool in this repository, and the result is pinned.
- At the next Camoufox bump the tool refuses the new archive, which is
  the reminder to look at the new build's `main.js`: adapt the tool and
  its two checksums, or delete them where upstream no longer forces the
  focus (`docs/runbooks/engine-firefox.md`, "Moving to a new Camoufox
  build").
- Chrome is unchanged: its page is still told only of the pointer while a
  tab is in front of it (spec §10.5). That is the driver's emulation of
  the focus and a matter of its own.
- Every machine and container that installed the build before runs
  `just setup-camoufox` again (CI's does on every run); an image is built
  anew.
