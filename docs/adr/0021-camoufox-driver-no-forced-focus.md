# ADR 0021: The pinned Camoufox runs without its driver's forced focus

Status: accepted on 2026-12-21 by the owner (D59; F282: "Patch it, own PR";
the option read "Remove the two lines at install (setup script, Firefox
Dockerfile, new pinned omni.ja SHA in host.ts and versions.md), with ADR
0021 citing ADR 0010's earlier Juggler patch"), and extended on 2026-12-22
by one added statement ("Add the statement"; the option read "Three driver
lines changed instead of two, recorded in ADR 0021. It merges only if the
full tests and a review pass and the events still match stock Firefox;
otherwise I come back to you."), and on 2026-12-24 by two for each browser
window (F445: "Yes, change Firefox (Recommended)"; the window on the whole
screen: "Yes, fix both (Recommended)"; the first addition at the end), and on
2026-12-28 by one for a window that opens behind the menu bar ("Yes, fix it
(Recommended)"; the second addition). Any other change of the driver is a new
question to the owner. It does not change the pin of ADR 0011: the build
is still `v156.0.1-beta.39`, fetched by URL and checksum. It changes what
the engine runs of it, by 252 bytes, 1488 since the first addition and 1474
since the second.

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
| with the change | `6d572c8182c693f2f8e454c34c76e2fb941674c9afbd87b71522cdda796b5d64` (until the addition below) |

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

Eight things followed from the focus being real, all measured:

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
- **A window that opens has the keyboard focus at once.** On a person's
  desktop the window manager gives it to a window as it is shown, so the
  window before is lowered and its page hears the `blur` whatever the new
  page does. On the persona's display nothing did, and the `blur` came
  only as the new window's page took the focus, some 55 ms later: a window
  that closed as it loaded could be gone before that, and the page that
  opened it heard nothing (14 of 108 openings on two processors). The
  engine now watches the windows of the persona's display (X11's
  `SubstructureNotify` on the root) for as long as the context is open,
  gives a new one the focus as it is shown, and gives it to the open
  tab's where one goes and no window has it. Menus, lists and permission
  prompts (override-redirect) take none, as under a window manager, nor
  does a window that asks for none (`WM_HINTS`, `_NET_WM_USER_TIME` 0, a
  type that is no window's, dialog's or tool's). The focus of a
  window that goes falls to none, not to the window under the pointer
  (X11's revert-to): that is mostly the open tab's, which then had the
  focus, lost it and had it again, and the page heard the pair twice (14
  of 186 openings on two processors).
- **A persona goes back from a new window once its page has the focus.**
  Camoufox gives that page the focus when the window is first painted, some
  80 ms after it is shown, and takes it from whatever has it. The driver
  mostly reports the page after that, but not always: a persona back
  before it lost the focus and had it again, and the page heard the pair
  twice (once in 496 openings, and in 12 of 24 where the way back was
  made to begin 1 ms after the window was shown, 4 at 20 ms, 2 at 40 ms,
  none at 60 ms). So the way back first asks the new window's page, in
  the driver's own world, which the page cannot see, whether it has the
  focus, for 500 ms at most.
- **No key goes out from when the display makes a window until the page
  has the keys again.** Firefox gives a key to the window it holds for the
  front one, whatever window the display gives it to, and while it builds
  a new one a key waits. It makes a window 76 to 355 ms before it shows
  it. In 84 windows opened as a text was typed, 98 of the 113 keys sent in
  that time were lost or went to the new window, and the step reported ok;
  the driver told of the window long after. The same root events tell the
  engine of a window as it is made: from then on the hand presses no key
  and no button, what it holds comes up before its next one, and it goes
  on, with the modifiers the next letter needs pressed anew, once no window
  is on its way, the open tab's window has the focus and its page says so.
  A window that is never shown is waited for 2 s, in which nothing is put
  in front, and the text goes on after it; menus and lists for no time.
- **A text goes on from the first key the page was not given.** A key sent
  just before a window is made can be lost too: 7 of 35 sent in the 30 ms
  before it were, the earliest 27 ms before. How many of the keys sent the
  page was given is read from the browser's own count of its events, and
  which from the field with the focus, in the driver's own world; only a
  number and yes or no leave the page. Back from a window, the hand types
  on from the first missing key if the field shows the ones before it, in
  their order and with what the page puts between them; else the step
  fails, as nobody can tell or a wrong text would come of it. So it does
  where a key is missing and the field shows none (a page that takes its
  keys for itself), where the page put its focus elsewhere, changed what
  was typed or selected it (the field of an address or a number does not
  say what is selected: it fails too once a window came in the middle of a
  text), and for any accent among the lost keys. Once a window came, the
  page has to have heard the whole text. A tab counts as a window here: one
  that closes itself at once has the focus for some 30 ms, and the key of
  that moment is lost (F382). A window that was open before and that the
  page brings back to the front makes no new one: there the step fails as
  its text ends, if the page has not heard it all and has no focus. Firefox
  may hold an accent the page never heard of and join it to the next key:
  typed again, it gave `´é` for `é` in 16 of 24 windows. What the page
  never tells stays unknown: letters that the new window's own field was
  given cannot be taken back, and neither a focus that moves within a
  closed shadow root is noticed nor a window of before that gave the focus
  back as the text ends.
- **The persona goes back from a dialog of the browser's own.** The dialog
  in which a file or a colour is chosen is a window like any other, and
  takes the focus: a stock Firefox under a window manager tells the page a
  `blur` (measured for both). No tab explains that loss, so where the
  flow's page has no focus and the browser reports no tab within 1.5 s, the
  page is put in front, and a step whose page stays without the focus fails:
  its keys would go to another window. The colour's dialog lets the clicks
  and the text through then, and the page has heard one `blur` and one `focus`,
  as in a stock Firefox. There the person's click on the page brought the
  `focus`; here it comes some 1.5 s after the `blur` and before the next
  click, as where a person goes back by the keyboard, and as after a window
  the page opened. The file's is modal
  (`_NET_WM_STATE_MODAL`, `WM_TRANSIENT_FOR`): while it is open no click, no
  key and no `focus` reaches the page, in a stock Firefox and here, and
  before this decision no click and no key did either. The page stays
  without the focus until the dialog goes, which it does with its tab, and
  the flow's steps go on for as long as no window has the focus. Where
  another one took it, a page's popup say, the page's window is put in front
  of that one first: with the focus given to a popup by hand, a flow's text
  went into it and the steps reported ok before. (Firefox refused the page's
  own `focus()` on its popup while the dialog was open.) The dialog is not given the keys, and the page's
  window is raised above it, neither of which a page can see: a flow's text,
  its Enter or its click would choose a file of the container's for the site.
  *Since F292 the persona closes it:* the dialog does not stay until its tab
  goes. After a look at it the persona presses Escape, and only for that key
  is the dialog given the keys. In a Firefox that nothing drives, under a
  window manager, the page then hears `cancel` while it still has no focus,
  its `focus`, and the `keyup` of an Escape held as long as a person holds
  it, whose `keydown` was the dialog's; here it hears the same, in the same
  order (measured).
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
- That holds for a window that closes the moment it loads too. In 792
  openings by eighteen browsers at once, 432 of such windows, 312 of these
  by ten browsers on four processors, the page heard one `blur` and one
  `focus` each time. Before the engine gave a window the focus, 14 of 108
  of these went untold on two processors, and 2 of 64 with room. (None in
  432 still allows for one in some 140.)
- The engine's own waits that ask the page whether it has the focus
  (`PageSession.focused`, F184 and F280) now read the real focus on
  Firefox; they did read a constant `true` before.
- Background tabs are throttled as in Firefox: a page behind another tab
  runs its timers as a hidden page does. A step that acts waits for its
  page to be in front (§10.5), and the look at an empty tab ends within
  2 s; the parity suite runs on the changed build.
- Kage runs a browser build that differs from upstream's release by three
  statements, five since the first addition and six since the second. The
  difference is reproducible from the release archive with a tool in this
  repository, and the result is pinned.
- At the next Camoufox bump the tool refuses the new archive, which is
  the reminder to look at the new build's `main.js` and `activateAndRun`:
  adapt the tool and
  its two checksums, or delete them where upstream no longer forces the
  focus (`docs/runbooks/engine-firefox.md`, "Moving to a new Camoufox
  build").
- Chrome's page is still told only of the pointer while a tab is in front
  of it (spec §10.5). That is the driver's emulation of the focus and a
  matter of its own.
- The rule for a key the page was not given holds for Chrome too since
  2026-12-23 (F357, the owner's decision, "Type on where safe"): Kage finishes
  the text only if the page never noticed the lost key, otherwise it reports a
  failure, in both browsers. Neither Chrome's driver nor the browser changes
  for it. What Chrome does otherwise than Firefox, and where a step fails, is
  in spec §10.5.
- Every machine and container that installed the build before runs
  `just setup-camoufox` again (CI's does on every run); an image is built
  anew.

## Addition of 2026-12-24: two statements for each browser window

### Context

**Prints.** Every silent print of a browser ended in one file, whose name
the browser reads from its profile: a print of the shortcut, which Kage
presses for a PDF, and a page's own `window.print()`. The engine told them
apart from outside, by what each document said of its prints and by the
order of the files. That left a page's PDF open to be a frame's print in
one case (F445) and refused many that were right. Inside the browser there
is no doubt: only `window.print()` comes to `PrintUtils.startPrintWindow`
with a `windowDotPrintOpenWindowInfo`, and nothing a page does comes there
without one.

**The size of a window.** Camoufox holds the size of a window it starts
for its first five seconds, against window managers that change it
(`browser/omni.ja`, `modules/CamoufoxWindow.sys.mjs`). It does so too where
the window has the whole screen, and a change of size takes a window out of
that state.

### Options

- **F. A branch in `printUtils.js`**, where the print starts. The first
  place that was named, and a wrong one: everything below
  `chrome://global/content/` and `chrome://browser/content/` is
  content-accessible. A page can load the script with a few names of its own
  in place of what it expects, and read the text of every function in it.
  Camoufox keeps its own code out of these scripts for the same reason.
- **G. A statement in the driver, which gives each window's `PrintUtils` a
  function around that one.** The driver sees every browser window as it
  opens, the first one too, which it may find open. A page can load neither
  its modules nor what a browser window holds; the file it can load stays as
  the release has it.
- **H. A change of `CamoufoxWindow.sys.mjs`** for the size: a second archive
  with a second pair of checksums.
- **I. A statement in the driver that has the window's `resizeBy` do nothing
  while the window has the whole screen.** The script calls exactly that.

### Decision

G and I, both in `onOpenWindow` of `modules/juggler/TargetRegistry.js`, once
the window has its tabs. They take the room of the comments there: one
archive, one checksum, every offset as it was. 1488 bytes differ from the
release.

| | SHA-256 of `omni.ja` |
|---|---|
| as the release ships it | `85848ad445652be44f7b11186b14b7d52c381c269419738c0a2ec2dcff7675bc` |
| with all five statements | `683b8a434dbda7b690082935398d28154b6f1377d98c254528934c9a08ceebd3` (until the addition below) |

A print of the shortcut takes the settings a silent print takes in the same
script and puts `keys-<tab>.pdf` in the place of `page.pdf` in the file's
name. The number is the `browserId` by which the driver names the tab's top
frame: a print that lands late, of a tab that is gone, is never the next
one's. A
page's own print runs the script's own function, as before.

### Consequences

- The engine reads only the file that has the keys' name (spec §10.5). A
  window without the statement would print the shortcut into `page.pdf` or
  open a dialog; then there is no such file, and the PDF fails with the
  error of a print that made no file. It is never another print's.
- `PrintUtils`, which a browser window loads at its first print, is loaded
  as the window opens.
- What an installed build has of the first three statements alone, the tool
  refuses: `scripts/setup-camoufox.sh` unpacks the release anew.
- At a bump of Camoufox four places are to be looked at instead of two: the
  runbook names them.

## Addition of 2026-12-28: a window that opens behind the menu bar

### Context

The window of a macOS persona begins below the menu bar, 25 px from the top
(owner decision, 2026-12-28; spec §10.3). The persona's display moves a
window there that comes up higher. A page that opens a window goes on as soon
as Firefox has made it, and the display's move comes some milliseconds later.
Only the browser itself can have the window in its place before that page's
next line.

### Options

- **J. A statement in the driver, which moves the window as it opens.** The
  driver sees a browser window before the page that opened it goes on, and
  before Firefox puts it where that page asked for.
- **K. Leave it to the display alone.**

### Decision

J ("Yes, fix it (Recommended)"; measured first, and only with all Firefox
suites green; nothing changes for Windows personas). It stands in
`onOpenWindow` of `modules/juggler/TargetRegistry.js`, before the two of the
first addition:

```js
const y = Services.prefs.getIntPref('kage.menu_bar', 0);
if (y && domWindow.screenY < y) domWindow.moveTo(domWindow.screenX, y);
```

Its room is Kage's own: the comment above those two is shorter, and they are
written with shorter names and do what they did. Nothing else of the driver
goes, and every offset is as it was. 1474 bytes differ from the release.

| | SHA-256 of `omni.ja` |
|---|---|
| as the release ships it | `85848ad445652be44f7b11186b14b7d52c381c269419738c0a2ec2dcff7675bc` |
| with all six statements | `0f7f75419358b7e61a63dd23952d5fbc5d2937ea00ae03d52c65e208a0692997` |

### Consequences

- The height comes from the launch plan, as the preference `kage.menu_bar`: 25
  for a macOS persona. Every other persona gets no such preference, and the
  statement does nothing for it. A page can read neither.
- A window that a page opens without a place, or with a side alone, is below
  the menu bar from that page's next line on. One that is placed lower opens
  where it was asked for.
- One that a page places behind the menu bar is still moved by the display
  alone. Firefox puts it there after the last script of the browser's own, so
  no statement of the driver can come after it (`nsWindowWatcher.cpp`,
  `SizeOpenedWindow`; measured).
- The statement runs once for each window, as it opens: not for a tab, and
  not for a window that takes the whole screen afterwards.
- The display goes on keeping every window below the menu bar: it has those
  that are moved later, and those that are no browser window.
- What an installed build has of the first five statements alone, the tool
  refuses: `scripts/setup-camoufox.sh` unpacks the release anew.
