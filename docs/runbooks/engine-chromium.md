# Runbook: the Chromium engine

How the Chromium sidecar makes a persona, what its container needs from the
host, how to check that it still looks like a person's browser, and how to
move it to a new Chrome. Spec §10 and ADR 0009 are the contract; this page
is the practice.

## What a persona is made of

A chromium persona is a real Chrome stable, headful on its own X display,
with a persistent profile and an authenticated proxy. Nothing is spoofed:
what a page reads is what the browser really is,
the same in the window, in every iframe and in every worker.

| What a page can read | Where it comes from |
|---|---|
| operating system, `User-Agent`, Client Hints | the Chrome in the image: Linux x86_64 (ADR 0009) |
| screen and window size | the persona's own Xvfb display, sized from its fingerprint |
| work area (`screen.avail*`) | the display announces a desktop's top bar of 32 px (the `_NET_WORKAREA` hint) and the window sits below it, as a maximized window on GNOME does; its place is written into the profile (`browser.window_placement`) before each start, since the switches `--window-position` and `--window-size` would hold for every popup too (F506) |
| a window on the whole screen | the display gives it to a window that asks, and the window's place back afterwards (engine-core `x11/desktop.ts`), as a window manager does; the hand then finds the page from the top of the screen, not below the bar |
| keyboard (`KeyboardEvent.code` against `key`) | the display's layout, set from the persona's locale, its language and country together (`fr-CA` on Canadian French, `fr-CH` on Swiss French; F243), with `setxkbmap` |
| time zone | `TZ` of the browser process, the persona's zone |
| languages, `Accept-Language` | `--lang`, `LANG` with a locale of that name (`bin/chrome-affinity.sh`), and `intl.accept_languages` in the profile |
| `hardwareConcurrency` | a CPU affinity mask: the persona's count, at most the host's |
| WebGL vendor and renderer | Mesa llvmpipe through ANGLE, or the host's GPU (below) |
| cookies, storage, history | the persona's profile directory, kept between contexts |
| WebRTC addresses | none: `disable_non_proxied_udp`, no UDP leaves outside the proxy |
| media devices, `AudioContext` | a PulseAudio in the container with one output and one input that go nowhere (`SIDECAR_AUDIO=pulse`, the image's default) |
| device memory, fonts | the host and the image; the fingerprint lists them as `host_bound` |
| storage of a cross-site frame | partitioned, as in a Chrome nobody configured: a frame of site B inside site A sees none of B's first-party storage. Up to 1.0.1 the driver's default switches turned partitioning off (security review T2); see "How Chrome is started" |
| `http` addresses of public hosts | tried over https first, as Chrome does, falling back to http by itself |

One browser process per persona context: a persistent profile is a browser
process of its own in Chrome. `SIDECAR_MAX_CONTEXTS` (default 3) is
therefore also the number of browsers a container runs at once.

## How Chrome is started

Chrome gets the switches Kage names and no other default of the
driver's (ADR 0014; `engine-chromium/src/launch-plan.ts`). Everything
else is Chrome's own default, as in a Chrome nobody configured. The Chrome
switch audit measured every switch patchright 1.63.0 passes by default
against a stock Chrome 155 that nothing drives: the reference page, a local
CreepJS, `chrome://version`, screenshots of the display, the parity suite
and the echo.

| Switch | Why it stays |
|---|---|
| `--no-first-run` | the driver: a new profile's first-run window holds the start page, and the launch times out |
| `--no-default-browser-check` | a bar over the page on every start of a Chrome that is not the system's default browser; a person who made it the default never sees it |
| `--disable-search-engine-choice-screen`, `--disable-hang-monitor`, `--disable-prompt-on-repost` | modal dialogs over the page (the EEA's search engine choice, a page that does not answer, a reload of a POST) would take the hand's clicks; no page sees them |
| `--disable-breakpad` | no crash dump with a page's memory and the persona's proxy credential on the personas volume; a Chrome without its user's consent uploads none either |
| `--disable-dev-shm-usage` | a container's `/dev/shm` may be 64 MB |
| `--password-store=basic` | a profile's secrets stay in the profile, never in the keyring of a developer's desktop; the image has none and gets the same store |
| `--export-tagged-pdf`, `--enable-features=CDPScreenshotNewSurface` | the PDF and screenshot captures as they are measured |
| `--disable-background-networking` | Google's background services stay quiet through the persona's proxy (a known tell for Google's properties, below) |
| `--disable-blink-features=AutomationControlled` | the driver's `--remote-debugging-pipe` turns Chrome's automation flag on; without this `navigator.webdriver` is `true` |
| `--test-type` (Kage's) | suppresses Chrome's startup bars, among them the one about the switch above ("an unsupported command-line flag", 56 px of the viewport on every start); it changed nothing a page reads |
| `--hide-crash-restore-bubble` (Kage's) | "Restore pages?" would lie over the page's top right at every start after a browser that did not end by itself, and take the hand's clicks. Chrome counts such a start as any other then: a minute later it drops the session cookies nobody used for seven days (F580); it changed nothing else a page reads |
| `--disable-features=MediaRouter,DialMediaRouteProvider,OptimizationHints` (Kage's) | known tells kept on purpose (below) |
| `--lang`, the GL switches | the persona (above) |
| `--proxy-server`, `--proxy-bypass-list=<-loopback>`, `--user-data-dir`, `--remote-debugging-pipe`, `about:blank` | the driver's connection and the proxy |

Left to Chrome since 1.0.2, among others: `ThirdPartyStoragePartitioning`,
`HttpsUpgrades`, `PaintHolding`, `Translate`, the background timer
throttling of a tab behind another, `--force-color-profile=srgb` (no
display profile on Xvfb anyway) and `--disable-sync`.

Four settings a person has as well are off in the profile, since what Chrome
shows for them lies over the page and takes the hand's clicks and keys while
the page hears nothing: the list of earlier form entries
(`autofill.profile_enabled`, F512), the offer to translate a page in
another language than the persona's (`translate.enabled`, F585), "Save
password?" after a form with one was sent (`credentials_enable_service`) and
the bubble of a finished download (`download_bubble.partial_view_enabled`,
both F635). No page can read any of them. "Save card?" is left to Chrome:
after a form with a card number was sent, a step at the page's top right fails
under it with "a window or a question of the browser's own lies over" its
element. `Escape` does not close it: the page is given the key (F636). Chrome still tells a page's
language, and `Translator` and `LanguageDetector` answer a page as before.

`PaintHolding` keeps the page before on the screen until a new document has
painted something, for half a second at most, and any Chrome drops the moves,
presses and keys that come meanwhile. So a step of a flow that points, clicks
or presses a key waits for the first paint, or for 650 ms after the page
loaded where it paints nothing (F421); the wheel is not waited for. Chrome
counts from when it begins to render the page: for a slow body or stylesheet
long after the answer began, and never after `load`. On a page that still
loads the 650 ms count from its next frame. This wait is never longer than 2 s.
A `press` first waits until the page shows something, for as long as the step
has time (F555, in Firefox as well): a page whose stylesheet has not come hears
no key. A step
with `human: false` waits too where it clicks, hovers or presses a key;
`type` and `select` use no mouse or keyboard then.

A page that calls `window.print()` opens Chrome's print preview over itself
and stands still until it is closed. A flow, and a visit that scrolls or
dwells, closes it with Escape after a short look (F579, spec §10.5). A
`timeout` that says "Chrome's print preview is open over it" comes from a
fetch without such a behavior whose page printed before it was read,
or from a page that prints again and again. The preview of a window the page
opened, such as a receipt, holds the page up too and is closed in that window.
Whose a preview is Chrome says by its title alone, which `Target.getTargets`
has some 100 ms after it opened: one of two tabs with the same title is left
open, and a step fails with "its renderer is stuck". The next request runs in a
tab of its own and is not touched by it.

A question of Chrome's over the page, as whether a site may send messages, and
its window for a passkey are no target and no window of the display's. A flow
notices one by the page not feeling the pointer that came to a step's element,
and closes it with Escape (F636, F637, spec §10.5).

What the HTTPS upgrade looks like in a result: an `http` address of a
public host is asked on 443 first. A site with https gives the page over
https, and the result's `final_url` says so. A site without it is asked
again over http at once (a refused connection), after about 90 ms (a
certificate the browser does not trust) or after 3 s (a port that never
answers), with no interstitial; the result then shows Chrome's own way
back as the one hop of its chain, an internal `307` from the https
address, which no server sent. Names that are not unique (`*.test`,
`*.localhost`, a single label, an address) are never upgraded, so the
test world needs no TLS for it.

Two tests keep the list: a unit test reads patchright-core's own default
list from the installed bundle and checks that each switch is either kept
or left out, and an integration test reads the browser process's command
line and fails on any switch Kage does not name. A patchright bump that
adds or respells a default fails the first; review the new switch against
a stock Chrome as the audit did (its scripts are in the audit's evidence),
then put it in one of the two lists.

## Known tells

What a page or a server can still tell of a Chromium persona and of no
stock Chrome, measured; the pool-level ones are also in the security
review.

| Tell | Who sees it | Why it stays |
|---|---|---|
| WebGL from Mesa's llvmpipe, reached by `--ignore-gpu-blocklist`: a stock Chrome on such a machine refuses llvmpipe and has no WebGL at all | a page | identity (ADR 0009); the host's GPU through `SIDECAR_GL=host` is the answer |
| `LanguageDetector`, `Summarizer` and `LanguageModel` answer `unavailable` (`OptimizationHints` off); a stock Chrome says `downloadable` | a page that asks | a page's `create()` after a click would otherwise download a model through the persona's proxy, for `LanguageModel` gigabytes; measured only offline |
| no variations seed, no Safe Browsing list update, no `X-Client-Data` header to Google's properties (search, YouTube, reCAPTCHA's frames) | Google | `--disable-background-networking`; measured live, the switch saves about 50 kB per persona-hour and keeps two Google hosts quiet ("What an idle browser costs") |
| Cast discovery off (`MediaRouter`, `DialMediaRouteProvider`) | nobody measured: `PresentationRequest.getAvailability()` and Remote Playback answer the same | no page can start multicast discovery on the sidecar's network |
| the pointer leaves the page (`pointerleave`, `mouseout`) while the page stays visible, focused and drawn at 60 frames a second, as when a tab it opened is in front of it | a page that listens to the pointer | the driver's focus emulation (`Emulation.setFocusEmulationEnabled`), which has every tab believe it has the focus; not of the engine's own doing (F280) |
| two documents both say they have the focus: the page and a tab that loaded behind it | a same-origin opener that compares them | the driver's focus emulation, as above (F280) |
| a window a page opened has no title bar: its page can begin at the very top of the work area (`screenY` 32), where GNOME's and Xfce's window managers put it 24 to 37 pixels lower | a page that opens a window and reads its place | no window manager runs on the persona's display, and nothing else draws one (F506) |
| `history.length` counts the driver's `about:blank` start page | nobody: the same as for a person who opened a new tab and typed | — |
| every request starts in a fresh tab (F96): the page that was open sees `blur`, `visibilitychange` and `pagehide` as its tab closes, and the next page a window with the same values | the page that is left, which could record it; a person who opens a new tab does the same to the page they leave | a persona's tab must hold nothing of another request (spec §10.5, §16.5); only a crawl's pages share a tab |
| a character the persona's layout has no key for and no dead key makes (`ñ` on a German layout, Cyrillic, emoji) is typed on a spare key lent before the text: the page sees its own `key` with an empty `code` | a page's key listener | no key of the layout gives it; a real person would use an input method; up to 2.0.4 Chrome named such a key `"\u0000"` and held it 0 to 29 ms (QA round three, browser-07), and after that every key lent after Chrome's first key on the display was still `"\u0000"`: Chrome reads the key map only at its first key and when the display announces a new keyboard, which lending a text's spare keys and giving them back now do (QA round four typing-01, #105) |
| past the twelve spare keys of the German layout, the text's keys are lent again as it is typed (F229): the page sees nothing beyond the empty `code` above; a character that finds no key of its own at its press (another typing holds the spare keys) is still typed on the one key lent at the press, out of its hold | a page's key listener | measured with twenty-five distinct letters: each named, held 67 ms or more and 61 to 180 ms after the key before it (spec §10.4) |
| a letter a dead key makes (`é` on a German layout) is typed `´` then `e`, and the page hears what Chrome on a Linux desktop sends: `keydown` `Process`/`Equal`, `keyup` `Dead`/`Equal`, `keydown` `Process`/`KeyE`, `keyup` `e`/`KeyE`, then the composed `é` | a page's key listener | it is Chrome's own handling of real X key events through GTK's input method, as on any Linux desktop, and a Chromium persona claims Linux (ADR 0009). A Windows claim, which no Chromium persona makes, would not match: Chrome on Windows sends `keydown` `Dead` and then `keydown` `é` (the UI Events specification's dead-key sequence; not measured here, no Windows host) |
| `^` and `` ` ``, which the German layout has only as dead keys, are typed as the dead key and then the space bar, as a German typist types them (F244; they were typed on a lent key): the page hears `keydown` `Process`/`Backquote` (`Process`/`Equal` with Shift for `` ` ``), `keydown` `Process`/`Space`, then the composed accent; a lent capital (`Ñ`; `Ç` on AZERTY, whose `ç` keeps its own key) is typed with Shift on its small letter's lent key | a page's key listener | Chrome's own composing through GTK, as for `é` above |

## Settings

Set in `deploy/.env` (`deploy/.env.example` lists them) or on the container.

| Variable (compose) | Sidecar variable | Default | Meaning |
|---|---|---|---|
| `KAGE_SIDECAR_TOKEN` | `SIDECAR_TOKEN` or `SIDECAR_TOKEN_FILE` | none, required | The shared secret. Every route needs it, health and metrics included. At least 24 characters. |
| `KAGE_SIDECAR_MAX_CONTEXTS` | `SIDECAR_MAX_CONTEXTS` | 3 | Contexts at once. One more answers `context_limit`. |
| `KAGE_SIDECAR_CONTEXT_IDLE_MS` | `SIDECAR_CONTEXT_IDLE_MS` | 360000 in compose, 120000 elsewhere | An unused context is closed after this; the profile stays. Kage closes a persona's context itself after `scheduler.context_idle` (5 minutes): keep this above it. |
| `KAGE_SIDECAR_MAX_PAGES_PER_BROWSER` | `SIDECAR_MAX_PAGES_PER_BROWSER` | 500 | A browser is restarted after this many navigations. |
| `KAGE_SIDECAR_STALL_MS` | `SIDECAR_STALL_MS` | 30000 | How long the sidecar may stop answering (its event loop, or an operation that outlasted its bound and does not end) before it ends itself, so that compose starts it again (F103; see "A page that stops the engine"). 0 never; else 2000 to 3600000. |
| `KAGE_SIDECAR_GL` | `SIDECAR_GL` | `llvmpipe` | `llvmpipe`, `swiftshader`, `none` or `host`. |
| `KAGE_SIDECAR_AUDIO` | `SIDECAR_AUDIO` | `pulse` in the images, `none` elsewhere | The sidecar runs a sound server for its browsers; without one a browser lists no media device. |
| `KAGE_SIDECAR_SELFTEST_PROBE_URL`, `…_ECHO_URL` | `SIDECAR_SELFTEST_PROBE_URL`, `…_ECHO_URL` | unset | The self-test's own pages when a request names none. |

On the kage side: `sidecar.chromium_url`, `sidecar.connect_timeout`,
`sidecar.timeout` (longer than the longest navigation), and
`sidecar.connect_retries` (a call is repeated only when the connection could
not be made at all; a request that reached the sidecar never is).

## What the container needs

`deploy/compose.yaml` holds all of it; the stack smoke test
(`just test-e2e`) checks it on a running container with a real context open.

- **User 65532, read-only root filesystem, every capability dropped,
  `no-new-privileges`.** Writable: `/tmp` (tmpfs), the personas volume, the
  sidecars' own files (`sidecar-files`, below `/var/lib/kage/artifacts/sidecar`;
  the stored results are on a volume no sidecar mounts), `/dev/shm` (1 GB; the 64 MB default crashes tabs).
- **Time to stop.** `stop_grace_period: 45s`: a sidecar told to stop ends
  the visits under way and closes its browsers, which write their profiles
  to the end. Docker kills it after 10 s where the file says nothing. A
  killed one costs its personas what their browsers had not written yet, and
  nothing else: what a killed Chrome leaves of its lock (`SingletonLock`)
  is cleared before the next one starts on that profile. Up to 2.2.1 it had
  to be removed by hand, with the sidecar stopped: Chrome ended with 21 and
  the persona's every visit with `provider_error`, reason `sidecar_error`
  (F515). "another browser still runs on this profile" now means just that: two sidecars, or
  a Chrome that did not end, on one personas volume.
- **Chrome's sandbox on.** Kage never passes `--no-sandbox`. The sandbox
  puts every renderer into its own user, PID and network namespace and
  chroots it. Docker's default seccomp profile refuses those system calls
  to a container without `CAP_SYS_ADMIN`, so the service uses
  `deploy/seccomp/chromium.json`: Docker's default profile plus one rule
  allowing `chroot`, `clone`, `setns` and `unshare`. Nothing else differs.
  It is derived, not hand-edited:

  ```bash
  curl -fsSLO https://raw.githubusercontent.com/moby/profiles/<commit>/seccomp/default.json
  node scripts/derive-chromium-seccomp.mjs default.json <commit> > deploy/seccomp/chromium.json
  ```

  The commit in use is recorded in `docs/versions.md` and in the file's own
  comment. Re-derive it when Docker's default profile changes.
- **Unprivileged user namespaces on the host.** The sandbox creates them.
  There is no weaker sandbox to fall back to: the image's `chrome-sandbox`
  has no setuid bit and `no-new-privileges` would void one, so where the
  host refuses the namespaces Chrome does not start. The smoke test reads
  the user map of every renderer, which shows the namespace (F13).
  Most distributions allow it. Ubuntu 23.10 and later restrict it through
  AppArmor for programs without a profile; inside a container that surfaces
  as Chrome failing to start with "No usable sandbox". Either load an
  AppArmor profile for the container that allows `userns`, or set
  `kernel.apparmor_restrict_unprivileged_userns=0` on the host. CI runners
  on Ubuntu 24.04 need the same setting (the workflow sets it).
- **Not root.** Chrome refuses to sandbox itself as root. The same holds
  for the sidecar's integration tests: run `just test-node` as a normal
  user.

When Chrome does not start, the sidecar answers `browser_launch_failed`
with Chrome's own message. "Failed to move to new namespace" or "No usable
sandbox" is one of the two points above.

### A real GPU instead of software rendering

`llvmpipe` is what a Linux machine without GPU acceleration reports. A
container can show a real renderer when a GPU of the host is mapped in. No
code changes:

```yaml
# deploy/compose.override.yaml
services:
  browser-chromium:
    devices: ["/dev/dri:/dev/dri"]
    group_add: ["<gid of the host's render group>"]
    environment:
      SIDECAR_GL: host
```

Every persona of that host then reports the same GPU, as every browser on
one machine does; the fingerprint names WebGL as host-bound for that reason.

Compose reads `deploy/compose.override.yaml` only when it finds the files
itself; a command that names `--file` reads exactly what it names. With
an override, every command names both files, `docker compose --file
deploy/compose.yaml --file deploy/compose.override.yaml ...`: one that
names only `compose.yaml`, as the commands of these runbooks do, recreates
the service without it, and nothing says so. Here: `up --detach --wait
browser-chromium` with both files (QA round three, ops-01).

## Claiming another system

A Chromium persona is the Linux it runs on, and there is no switch for
anything else (ADR 0009): a Chrome on Linux that claims Windows says Windows
in the window and Linux in every worker of the same page, and no method
changes that. The sidecar refuses such a claim with `invalid_request`, and
`kage config check` a `personas.mix` that names one.

### A tab whose site has not answered

The driver reports a tab a page opened once its first document came. Until
then it is in no list of the driver's, for as long as the site holds its
answer back (measured on 155: after 2 s, 20 s and never, by
`window.open` with and without `noopener`, a `target=_blank` link and from
a frame). So the engine keeps its own list: the debugger session it has on
the browser tells of every target as Chrome opens it
(`Target.setDiscoverTargets`; nothing is attached to a page), and
`Target.closeTarget` closes one there whatever it waits for (5 to 8 ms, and
the site sees its connection let go). Only targets created as a `page`
count. A page Chrome renders ahead for the same tab is no target it tells
of, and one for a new tab an `other` that goes within the millisecond.

In a flow the persona looks at such a tab for 0.7 to 2 s and goes back to its
page (spec §10.5). Whether the page is in front again is Chrome's word:
`Page.bringToFront` activates the tab and answers within some 5 ms; one that
fails, or takes longer than 1 s, fails the step. The page cannot say it. The
driver switches `Emulation.setFocusEmulationEnabled` on for every tab, so
`document.hasFocus()` is `true`, `visibilityState` `visible`, and no `blur`,
`focus` or `visibilitychange` comes, while another tab is in front (measured
on 155). What the page does hear is the pointer: behind a `noopener` tab a
`pointerleave` and `mouseout` about 10 ms after the press (`relatedTarget`
null, at a point 87 px too low, Chrome's top bar), and `pointerenter` and
`mouseover` at the unchanged point as it is put in front; behind a tab
opened otherwise one `mousemove` at the unchanged point as it is put in
front, some 200 ms before the hand moves. The same comes of a tab that was
answered at once (F184). Nor does the browser process name the tab in front, and the order
of `Target.getTargets` does not tell. A tab that opens afterwards is told
of by its event. Chrome opens one tab a script asks for with one press, and
none without a press.

Chrome can lose a key it is given as it opens a tab or a window, up to some 80
ms before it tells of it (F357: 124 of 599 texts, most of them aimed at that
moment). engine-core's `key-counts.ts` notes as a text begins how many
`keydown` and `keypress` events the browser has counted for the document.
After something came in front, and at the end, `key-ear.ts` compares them with
the keys sent. A `keydown` short is a key the page never heard, and the hand
types on from it if the field shows the ones before it. Every `keydown` there
and a `keypress` short is a letter that was lost after its key, or that the
page refused: the step fails. Now and then the letter comes without its
`keydown`: it counts as given where the field shows it. A step that fails with
`something came in front of the page as the text was typed` says which of
these it was, and never a letter (spec §10.5).

The browser's first page is a tab the driver opens, as every later one is
(F64). The tab Chrome starts with has the keyboard focus in its address bar
and keeps it there while the driver loads a page, so that page heard no key
before a click, and a flow's first `press` went into the address bar. The
engine opens the fresh tab before any site is asked for, and closes the
start's blank tab then. Kage types no address: measured beside a stock
Chrome 155 that nobody drives, a page in a fresh tab of the driver's reads
and hears what it does in a new tab a person typed its address into.

The engine also gives a promise of the driver's that nobody waits for a
handler (`driver-promise.ts`: `setRequestInterception(true)`, which
patchright-core 1.63.0's `CRPage` constructor calls). It is done before
the browser's first tab: the bundle's `server.Page` is wrapped once, and
its `extraHTTPHeaders()`, which the constructor asks after it made the
network manager and before that call, reaches the manager's class. Each
tab the engine makes its own checks it again. What the driver sends is the
same. The names are private: a bump of patchright checks that they are
there (the engine refuses to start a browser otherwise), and whether the
handler is still needed.

## Checking a persona: the self-test

`POST /v1/contexts/{id}/selftest` loads pages in the persona's own context
and judges what they show. A finding is `pass`, `warn`, `fail` or `unknown`;
a `fail` on an automation flag, an identity mismatch or a transport
mismatch is hard and fails the test whatever the score. `unknown` (a page
that could not be reached or read) changes no score and sets
`complete: false`, so an outage of a test page never counts against a
persona. A page whose navigation fails (`page.goto` ends in a timeout, a
proxy or a network error) is loaded once more after a fixed pause of five
seconds before it counts as unreachable, so a page run by others may see
the exit address twice in one run; the page's report says how many loads
it took (`attempts`), and `kage selftest browser` prints "loaded on the
second attempt" for such a page. A page that arrived is judged as it is
and never loaded again, whatever its checks say (F95: the first nightly
live run lost its verdict on one timed-out load of bot.sannysoft.com
through one proxy).

| Page kind | What it is | Who runs it |
|---|---|---|
| `probe` | Kage's coherence probe, `tests/fixtures/site/probe/`: the full bar of ADR 0009 | the operator |
| `echo` | `/browser` of `kage echo serve`: JA4, HTTP/2 and header order, against the recorded capture | the operator |
| `sannysoft` | bot.sannysoft.com | a third party |
| `creepjs` | CreepJS: "headless" and "stealth" must be 0 % and fail hard; "like headless" is a warning above the engine's threshold, below | a third party |
| `generic` | any page, read with regular expressions from the request | whoever |

Kage's own pages are the default set. Third-party pages are loaded only
because someone asked: they see the exit address of the proxy.

**"like headless" (F23).** CreepJS adds up traits that headless browsers
share with some real ones, so an ordinary browser is not at zero, and what
is ordinary differs by engine. `selftest.browser.like_headless_warn` is the
highest share without a warning, by engine:

| Engine | Recorded | Default | One trait more |
|---|---|---|---|
| `chromium` | 38 % (2026-10-19; a stock Chrome 155 on the same host too). 44 % on 2026-10-09, before the launch-switch audit | 40 | 44 % |
| `firefox` | 6 % in every run | 10 | about 13 % |

The check weighs a quarter of the page's others, so a warning alone fails no
run at the default `min_score` of 90, not even of CreepJS alone; the live
suite fails on it, because the recorded baseline passed. When the share
rises, find the trait before touching the threshold: the finding names the
entries that were true, `6% (prefersLightColor)` for Firefox. The page prints
only the share and a hash of its sixteen entries, and the sidecar looks for
the one set of them that gives both; `entries unknown` means that the page has
other entries now (`LIKE_HEADLESS_ENTRIES`, engine-core). Then compare with a
stock browser of the same major on the same host, against a copy of CreepJS served
locally. Raise the threshold only when the stock browser shows the same. The
sidecar judges at the threshold the request names.

```bash
kage selftest browser --proxy <proxy id>
kage selftest browser --proxy <proxy id> --engine firefox --third-party --json
kage selftest browser --persona <persona id> --third-party
```

| Flag | Meaning |
|---|---|
| `--proxy` | The proxy to leave through, with a stand-in persona. A retired proxy is refused. The stand-in's browser leaves through a forwarder of the command's own, as a persona's does through the server's, so the sidecar reaches its pages on the shipped compose and never holds the provider's credentials (F105). |
| `--persona` | Run the test as this persona instead, in its own context: its fingerprint, its profile, its proxy. The run is recorded for the persona (`docs/runbooks/personas.md`). Not with `--engine`, `--timezone`, `--language` or `--idle-before`. |
| `--engine` | `chromium` (default) or `firefox`. A Firefox stand-in persona claims Windows; see `engine-firefox.md`. |
| `--claimed-os` | The system the stand-in persona claims, in place of its engine's own: `macos` (or `windows`) on Firefox. A Chromium sidecar refuses anything but `linux` (ADR 0009). A stand-in of another claim keeps a profile of its own, `selftest/<engine>-<os>/<proxy id>`. Not with `--persona`. |
| `--timezone`, `--language` | Override the identity of the stand-in persona. By default its time zone, locale and languages are what a persona behind that proxy would get: the proxy's observed geo record and the list the engine's browser ships with in that country. |
| `--third-party` | Also load `selftest.browser.third_party_pages`. |
| `--idle-before` | Keep the context open and untouched for this long (for example `10m`) before the pages load. For measuring what the browser sends by itself; the sidecar's `SIDECAR_CONTEXT_IDLE_MS` must be longer, or it closes the context meanwhile. Not with `--persona`. |
| `--json` | One JSON document instead of a table. |

With `--proxy` the command stands in with one pseudo-persona per proxy
and engine: its seed is derived from the proxy's id and its profile
directory is `selftest/<engine>/<proxy id>` (`selftest/chromium/...`), so a
proxy shows the same browser on every run and the two engines never share a
profile. The command needs to reach the sidecar (`sidecar.chromium_url`);
with `just dev` that is `KAGE__SIDECAR__CHROMIUM_URL=http://127.0.0.1:8091`.
The sidecar must reach the command's forwarder back: `forwarder.advertise`
names the host it is told (`kage` on the compose network; the bound port
replaces the advertised one), and a sidecar run outside compose needs a
name for the machine the command runs on (the live suite starts its
sidecar with `--add-host host.docker.internal:host-gateway` and sets
`KAGE__FORWARDER__ADVERTISE=http://host.docker.internal:8899`, and binds
the forwarder to the address of Docker's bridge only). Every run is an
audit event (`selftest.browser`), one that Ctrl-C ended too: the command
closes its browser first, and a second Ctrl-C leaves that to the sidecar.

Through the forwarder the stand-in's pages pass the SSRF guard as every
persona's do. The operator's own test pages may live on a private
address: the forwarder relays those it knows, the hosts of
`selftest.browser.pages` and of `selftest.http.echo_url` in kage's
configuration. A page only the sidecar knows (`SIDECAR_SELFTEST_PROBE_URL`,
`SIDECAR_SELFTEST_ECHO_URL`, the pages a request names none for) on a
private or loopback address is refused, and the run says it read no page:
list such pages in `selftest.browser.pages` as well.

A run that read none of its pages tested nothing: the table ends
`INCONCLUSIVE: no page could be read, so nothing was tested`, the JSON
document says `verdict: inconclusive` and `passed: false`, and the command
exits non-zero (F105). The pages above that line say why each could not be
read. A run that read some of its pages and not all is `inconclusive` as
well, and the line says that the test is incomplete, unless a page it read
failed hard: then it failed (F676). A run that read none has no score: the
table says `no score`, the document's `score` is null, and neither the
sidecar's counters nor Kage's gauge read it as a pass or a failure (F77).
Before 2.0.2 the stand-in handed the sidecar the provider's proxy, which a
sidecar on the network `browsers` cannot reach: on the shipped
compose the command read no page and said `passed`, score 100. The same
holds for a persona (`kage selftest browser --persona <id>`, `kage persona
selftest <id>`, F185): its table ends with the same line, its JSON document
says `verdict: inconclusive` and `passed: false`, and the command exits
non-zero; before 2.0.3 those two exited 0 on a run that read nothing
(QA round two, flows-04).

The gated live suite (`just test-live`, `tests/live/browser-selftest.sh`)
runs it with `--third-party` through two proxies per run for each engine of
`KAGE_LIVE_ENGINES` (default `chromium firefox`), in containers hardened as
in production, and compares the findings with the recorded baseline of
that engine and major in `tests/fixtures/selftest/`. A run without a
baseline fails and says how to record one: `KAGE_LIVE_RECORD=1` records a
passing run as the new baseline.

### What an idle browser costs

Chrome talks to Google by itself. With `--disable-background-networking`
(kept, "How Chrome is started") most of it is off; what remains leaves
through the persona's proxy like everything else and counts against the
proxy plan, and no target sees it. Measured live in the Chrome switch
audit (2026-10-19, two DE proxies, ten idle minutes each on a fresh
profile):

| | bytes in 593 s | one persona-hour from a browser start | hosts asked for |
|---|---|---|---|
| Kage's switches | 26.8 kB | about 89 kB | `accounts.google.com`, `android.clients.google.com`, `www.gstatic.com`, `update.googleapis.com`, `www.google.com` |
| without `--disable-background-networking` | 33.7 kB | about 139 kB | the same, and `clientservices.googleapis.com` (the variations seed) and `safebrowsing.googleapis.com` |

`KAGE_LIVE_IDLE_SECONDS=600 just test-live` measures it again: Firefox's
first context stays open and untouched for that long; Chromium gets the
two windows of the table after its judged runs, each in a measurement
image (`tests/live/measure-chromium.Dockerfile`, Chrome's NetLog on) on a
fresh profile. The counters of the sidecar container's network interface
are read every five seconds, `tests/live/background-traffic.mjs` reports
the bytes of the first two minutes (a browser that has just started
fetches the most), the rate after that and what one persona-hour costs,
and `tests/live/netlog-hosts.mjs` the host names asked for. A sidecar's log,
samples or a NetLog that cannot be read fail the check. The interface
counts packet headers too, so a provider bills slightly less than the
figure.

**At every request, not only idle.** Every request opens a fresh tab
(F96), and Chrome then opens two or three connections to
`www.google.com:443`, through the persona's proxy like the rest; TLS hides
whether they are preconnects or requests. A browser that starts opens two
tabs, its own and the fresh one of the first page (F64), and asks for five
to seven until the second page is asked for, four to six of them before the
first; with its own tab alone it was three or four. (Measured on 2026-12-25
over 24 starts of each, with a proxy that refused every tunnel, so that
Chrome's further tries count too; a later request's tab asked for four or
five there.) Under `egress.mode: direct` all of it, and the idle traffic of
the table, leaves from the host's own address
([levels-and-egress.md](levels-and-egress.md)). The site a persona reads
sees none of it (QA round three, bgcalls-02).

**At every page with a form.** Chrome asks Google's Autofill server,
`content-autofill.googleapis.com`, about every page with a form it reads,
at levels 2 and 3, as a stock Chrome does to learn the fields' types
(feature `AutofillServerCommunication`; `--disable-background-networking`
does not turn it off). It sends the form's signature: hashes of the form's
and its fields' names and structure, from which Google can tell which site
and which form the persona is on. Answered, it is one query per page;
refused, Chrome asks again with a growing pause. It leaves through the
persona's proxy, or under `egress.mode: direct` from the host's own
address. A page without a form asks nothing, and Camoufox makes no such
call. Unlike the table's traffic it is not idle: it is made per page read
and carries what the page holds. The owner kept it on 2026-11-08
(`docs/security-review.md`, T9; QA round three, bgcalls-01). What is typed
into a form Chrome neither keeps nor offers later (F512); the question to
the server is another matter and goes on.

## Input and flows

Human input (the behavior engine of spec §10.4, the human steps of a flow,
the click on the link that leads to a crawl's next page) goes through the
mouse and keyboard of the context's own X display, not through the driver;
the measurements behind that, the motor profile of a persona and the entry
are described in `engine-firefox.md` and hold for both engines.
On chromium a wheel notch scrolls 120 px, and two notches within one frame
reach a page as one wheel event of twice the size.

A link (or a typed address) answered with a file to save is no page, and
the sidecar ends the click the moment Chrome begins to save it (F120): the
driver reports the file's answer like a page's, and the click used to wait
for a `load` that a download never fires, until the request's budget ran
out (60 s by default). Over plain `http` Chrome holds the download for the
person to allow and the driver hears of no download at all; the debugger's
answer for the main frame (`Content-Disposition: attachment`) says it was a
file there. The result is `ok` with the reason `download` (fetching.md).
The file itself is read from the browser's own download (F225): the driver
has Chrome save it into a directory of that browser's own as `<id>`, and as
`<id>.crdownload` while it comes, which is a prefix of the file at any
time. The sidecar reads it from there (`engine-core`'s `downloads.ts`,
`driver-download.ts`), has Chrome cancel one that is longer than
`max_body_bytes` or that its request no longer waits for, and removes each
when its request is over. The other files a page has the browser save go on
to limits of their own (spec §10.5).

The directory is `/tmp/kage-downloads-<pid>-<8 hex digits>` (mode 0700), in
both engines. It is removed when the browser closes or fails to start; what
a killed sidecar left is removed when the next one starts. In compose `/tmp`
is a tmpfs, so these files count toward the container's memory
(`mem_limit`, 4 GB). At worst one browser has 40 MB of other files and the
file that answers its request, up to `max_body_bytes`:

| Contexts | `max_body_bytes` 10 MB (`http.max_body_bytes` as shipped) | 100 MB (the most the sidecar takes) |
|---|---|---|
| one | 50 MB | 140 MB |
| three (`SIDECAR_MAX_CONTEXTS` as shipped), one sidecar | 150 MB | 420 MB |
| both sidecars | 300 MB | 840 MB |

The files are looked at ten times a second, so each can pass its limit by
what comes in a tenth of a second (1.2 MB at 100 Mbit/s), and a file of a
tab the driver does not report counts from its first second on. A log line
`the files the browser saves could not be looked at` says the limits are not
kept.

The place of a file is not in the driver's public face: a
bump of patchright that moves it fails the parity tests of a file.

## A page that stops the engine

A page can stop answering the reads of the engine: its script never yields,
or its renderer crashed. Every read is bounded (F103, spec §10.6): a crash
cuts the reads at once and the request ends `navigation_failed` ("the
renderer of the page crashed"), a read that takes longer than 10 s ends it
`timeout` ("the page did not answer a read within 10000 ms"); nothing of
the page is kept, and the persona's next request gets a fresh tab. Kage
retries such an attempt as it retries a timeout.

A read is not answered either while the tab waits for its next document:
Chrome answers none of the engine's reads of such a tab until that
document comes (measured 2026-12-18 with a click to a page that answers
after 30 s: the first read after the click waited out the limit). A click
to a page that never answers is no stuck renderer (QA round four,
flow-01; the review of #112). The engine says so of itself
(`readsWaitForCommit`), and the session counts the read limit from when
the navigation was asked, its redirect hops included (patchright reports
a hop's request finished before the next hop is asked: that ends no
wait), and never lets a read wait past the end of the request, a flow, a
navigation or a self-test page (F273; for the last two with the capture's
reserve, 4 s, past it): once that is
over, every read fails at once without asking Chrome anything ("the page
the tab was sent to (…) did not answer within … ms of being asked") until
the navigation ends. A step that read meanwhile fails
`timeout: …`; one that failed otherwise (a wait for an address or an
element that never came) fails so, with its own words after it, when the
navigation was under way as it began and its time (the read limit from
when it was asked, not the flow's end) was over when it failed; deciding
that asks the page nothing and costs no time. The result
names the address as `unanswered_url`, and Kage books the timeout to its
site, even when that request failed after the step or the page sent the
tab elsewhere since, whether or not that answered; an address the SSRF
guard refuses makes the attempt `ssrf_denied` instead. A redirect's
status Chrome does not follow (a `300`, or a `302` with an empty
`Location`) ends the wait as any answer does: Chrome shows its page, and
the result names nothing of where its `Location` points. The tab is kept
within the request and replaced at the next one, as is any tab whose
navigation is under way;
the look at the focus between a flow's steps does not ask such a tab, nor
does the way back's first look.

A load that failed is stopped with its request, and one that did not come
when its time is over: with the request where that is so by then, else 10 s
after it was asked for (F261, spec §10.6). Chrome's error page reloads itself
(`NetErrorAutoReloader`; 1, 5, 30 and 60 s after one another, then after
5, 10 and 30 minutes) while its tab is visible, with no switch of Kage's
against it: `--disable-auto-reload` would also change what a flow finds
after its click, and a site could tell. Instead the engine sends
`Page.stopLoading`, which is what the Stop button calls
(`WebContents::Stop`) and what ends those reloads until the next error
page. Measured on Chrome 155 (2026-12-19), in requests the site got after
the attempt had ended:

| What was left | Before | Now |
|---|---|---|
| a connection closed without an answer, 45 s idle | 9, three each at 1, 6 and 36 s | none |
| a tunnel the proxy refused, 9 s idle | the tunnel asked for again at 1 and 6 s | none |
| an attempt of 2 s at a site that hangs up after 4 s, 22 s idle | 5, at 2, 6, 11, 15 and 19 s | none |

The stop took 1 to 5 ms, and held right after a load failed, between two
such reloads and while one was on its way (62 flows ended at moments
100 ms or 250 ms apart; a reload on its way measured again on 2026-12-20,
8 flows 150 ms apart and 25 s idle). One sent in the few milliseconds
between a load's failure and Chrome's page for it does not hold, or is
refused (`Not attached to an active page`): the page comes after it and
reloads itself. So the engine waits for that page before it stops a load
that failed, and stops again where a load fails once its request is over.
The page counts only where it came after the latest request for a document,
since a tab that failed before shows `chrome-error://chromewebdata/`
already. The driver's event says so; a question to the page
(`Page.getFrameTree`) waits for the page's process, which a loaded host
starts late, and Chrome had asked the site again by then. Where Chrome's own
next try fails as the load did, Chrome gives that try up
(`Network.loadingFailed` with `canceled`) and keeps the page it shows: that
page is stopped then. A close of the tab as the page comes is lost too,
though Chrome answers it with success. So the engine tells Chrome again
every second, for the tab a fresh one replaced and for those a page opened
alike, with the command the driver itself uses (`Target.closeTarget`;
`Page.close` would run the page's `beforeunload`). After five times, 6 s in all, the request goes on without
it, and the sidecar logs `a tab did not close`. Such a tab stays open, with
its page, until the browser is replaced: no later request counts it among
its own, and the browser is replaced, as a warning says with that reason,
before the next operation that loads pages. A stop that fails or takes
longer than 1 s is a warning in the sidecar's log (`the load a request left
behind could not be stopped`), and the tab is replaced at the next request.

Some pages crash the renderer itself: a script that nests a few thousand
elements (about 1750 and more, measured 2026-11-02 on Chrome 155) overflows
its native stack, 8 MB as the container's `ulimit -s` leaves it. A stock
desktop Chrome shows "Aw, Snap!" for the same page. Such a page ends its own
request only (F146), mostly `navigation_failed`; `docs/01-spec.md` §10.6
lists the other answers. The same browser serves the persona's next
request in a fresh tab. Where Chrome itself ended with the page, the log
says `the browser ended` and the next request gets a fresh browser. Firefox
reads the same deep page whole in a second or two.

patchright 1.63.0 by itself retries its isolated world on a crashed frame
without end, on the sidecar's main thread, and nothing of the server runs
again: 100 % CPU, no answer, not even to the health check (QA round one,
extract-02). The engine ends those retries, and lets go of an answer that
Chrome sends late, for a command that a crash already failed. It wraps two
of the driver's methods while it runs (`engine-chromium/src/driver-crash.ts`,
ADR 0016); the package is unchanged. The wraps read private parts of the driver,
and where one is missing no context opens: `browser_launch_failed`, "the
driver is not the one Kage knows". `crash.integration.test.ts` covers the
rest of a bump of the driver. With either engine, the same is checked before
every launch of what lets the driver forget a response's body once it was
read (`engine-core/src/driver-body.ts`).

One message from a browser to the sidecar has a limit, with either engine
(`engine-core/src/driver-pipe.ts`): 64 MiB for an event, 192 MiB for the
answer to a command, such as a picture or a PDF. A browser that writes a
longer one is ended, and the log says `a message of the browser is longer
than the sidecar reads`, with the persona and the number of bytes. Its
running request fails, and the next one starts the browser again on the
same profile. Every other browser goes on.

All browsers of a sidecar share one more limit
(`engine-core/src/message-room.ts`): once their messages that have not
ended yet have more than 192 MB together, only the longest is read on, and
the pipes of the others with more than 16 MB wait. Nothing is lost, and
their browsers wait as they write. The next one goes on when that message
ended, when its browser ended or is closed, or when it sent nothing for 5 s.

Should the sidecar's main thread stop for another reason, its watchdog ends
the process after `SIDECAR_STALL_MS` (30 s) without a heartbeat, the log says
`the event loop stopped answering`, and compose's `restart: unless-stopped`
starts the container again. It counts only time in which it ran itself: a
host that froze for minutes (seen once under the load of several test stacks)
adds two of its looks at most, and ends nothing; Kage reopens the contexts it
needs from their profiles. That costs one restart of the sidecar, every
context of it included, and is a bug to report with the page.

An operation that outlasted the server's bound is answered `internal` and
its context closed. If it still has not ended a minute later (the driver
never settles what it waited for on the closed browser), the health check
fails and, `SIDECAR_STALL_MS` after that, the server ends itself: one such
operation restarts the whole sidecar, every context of it included, as the
watchdog's kill does. Both restarts keep the personas' profiles on their
volume; the end-to-end suite checks that a persona pinned by a session
reads a page again after one.

What to look at: `docker inspect --format '{{.RestartCount}}'` of the
sidecar's container, and the line of level 60 just before each restart in
its log.

## Captures and what they cost

A capture that a page can notice by an event is opt-in per request and
named in the result's `side_effects`:

| Capture | How | A page can notice |
|---|---|---|
| DOM, title, text, storage | read in an isolated world over the engine's own debugger session (below) | nothing |
| raw body | the bytes as sent, kept by Chrome's network process (`src/sent-bodies.ts`, F565); its text, marked as UTF-8, where it has none; of a PDF, which a page of Chrome's own shows, the file or nothing (F609) | nothing |
| headers, redirects, XHR and fetch bodies | network events; never request interception | nothing |
| console | the browser's log domain: network and security messages | nothing; `console.*` calls and uncaught errors are not captured on chromium |
| screenshot of the viewport | the compositor | nothing |
| screenshot `full_page: true` | the page is laid out at its full height once; of a page over 16,384 pixels a side (16,383 for WebP) or 48,000,000 in all, its first part, and `capture_notes` says `cut` (`src/picture-size.ts`, F578) | a `resize` |
| PDF | the print pipeline | `beforeprint`, `afterprint` |

An error answer with an empty body (an empty `403`, as a provider's proxy
refuses a plain `http://` target) fails the load at once
(`ERR_HTTP_RESPONSE_CODE_FAILURE`) and Chrome shows its `chrome-error://`
page, which names nothing of the answer. Its debugger heard it: the
engine's `DocumentRequests` keeps the main frame's latest document
request with the status of its answer (`Network.responseReceivedExtraInfo`,
and `Network.responseReceived` where Chrome announced a document), and
the result is `navigation_failed` with that `status` where it was the
answer to the address the tab was sent to, nothing kept (spec §10.2,
F189, F204). Over plain `http://` that is nobody's block; over `https`
the status is the site's verdict, as on Firefox. Before 2.0.4 Chrome's
result said `status: null` and booked nothing over `https`.

A page Chrome revalidates (answered `304`) shows the page it kept. The
driver reports the kept status (`200`) and the wire's header lines, the
304's few fields without `Content-Type`; the debugger's
`Network.responseReceived` announces the kept head brought up to date by
the 304's fields. Where the wire's status of the main frame's latest
document request was `304` and the announced one is not, the result has
the announced status and head (F178), as the Firefox engine reports such a
page from the heads it keeps. That head comes in the order of the
debugger's header object (Chrome 155: the 304's fields first, then the
kept ones by name), over any protocol, not the site's: its `headersText`
is the 304's own, so the order the site once sent the page in is not
known here (Firefox's kept heads keep it; QA round four, b85-02). Every
other page has the wire's lines in
the order the site sent them: the driver gives Chrome's lines sorted by
name (the debugger's header object holds them so), and
`Network.responseReceivedExtraInfo` carries the head as it came over the
wire (`headersText`), from which `DocumentRequests` reads the lines of the
main frame's latest document. Over HTTP/2 and HTTP/3 the debugger has no
such text and the driver's sorted lines stay (QA round three, browser-04).
A `CONNECT` the proxy refuses is `ERR_TUNNEL_CONNECTION_FAILED`,
which Kage reports as the proxy's refusal (`proxy_refused`) when the
forwarder saw it.

### Reading a page without touching it

The driver marks every evaluation of a page as a user gesture:
patchright-core 1.63.0 sends `Runtime.callFunctionOn` with
`userGesture: true`, as Playwright does. M5 measured what that means: a
page nobody touched reads `navigator.userActivation.isActive` and
`hasBeenActive` as true about 300 ms after `load`, with no input event
before it, and a new `AudioContext` is `running` where an untouched
Chrome's is `suspended`. Every navigation reads the page at least once
(the title and the text right after `load`), so that was true of every
page.

Since M5.1 nothing the engine reads of a page goes through the driver
(`engine-chromium/src/page-reader.ts`). The title, the text, the document,
selector waits, storage and the measurements of the behavior engine
(element boxes, the page's size and scroll position, the words in view)
are evaluated over the engine's own debugger session, the one that already
takes screenshots and reads cookies, with `Runtime.evaluate` in an
isolated world and no gesture flag. The driver keeps what does not
evaluate in the page (the launch, `goto`, `goBack`, the waits for a load
state and for a URL, network events) and the input of flow steps that ask
for it with `human: false`, which is visible to a page anyway.

- **A world of the engine's own.** A script registered for every new
  document (`Page.addScriptToEvaluateOnNewDocument` with a world name)
  puts a mark into that world, and every expression first checks the mark
  and that it runs in the top frame. The reason was measured: an execution
  context id is a small number that the next renderer process hands out
  again, and after a navigation to another origin id 1 was the new page's
  own world. With the check an evaluation that lands anywhere else reads
  nothing and is repeated in the right world. The world's name and the
  mark are random per context: no page can read either. patchright
  registers the same kind of script for its own world.
- **The `Page` domain is enabled on the engine's session** for that
  script: without it Chrome accepts the script and never runs it. The
  `Runtime` domain stays off, as before.
- **A wait for a selector looks every 100 ms** from the sidecar and leaves
  nothing running in the page. A selector is CSS.
- Measured on a page with a strict Content Security Policy and Trusted
  Types: the reads raise no violation and no error the page can see, also
  when an expression throws.

What a page shows now (`engine parity`, "reads a page nobody touched
without granting it user activation", and the M5 experiment rerun): not
active, never active and a `suspended` `AudioContext` at `load`, 300 ms
and 4 s later, with the selector wait and the DOM capture taken; still so
after a mouse that only moved; active from the `mousedown` of a click, as
for a person, and no longer six seconds after it.

A patchright bump needs no step for this: the engine does not use the
driver's evaluation at all, and the parity test fails if a read finds its
way back to it.

### The probe's check, and what it must not be tightened to

The coherence probe counts the trusted input events it receives and reads
`navigator.userActivation` and a new `AudioContext` when its script starts
and again half a second after `load` (a driver that reads a page touches
it within 300 ms of `load`).

| Finding | Fails or warns when | Hard |
|---|---|---|
| `automation.user_activation` | `isActive` or `hasBeenActive` is true, the page received no event that grants activation (`keydown`, `mousedown`, `pointerdown`, `pointerup`, `touchend`), and it was not reached from a page of its own origin | yes: it fails the self-test whatever the score |
| `automation.audio_autoplay` | an `AudioContext` runs, or the browser answers `allowed` when asked (`navigator.getAutoplayPolicy()` for `mediaelement` or `audiocontext`, Firefox only), under the same two conditions | no, a warning |

Three things a browser does for a person too were measured and are why
the rule is not stricter:

- A resting pointer gives Chrome a `mousemove` on a page nobody touched.
  It is input and grants nothing: the rule counts the events that grant
  activation, not input.
- Chrome carries a person's activation into the next page when that page
  was reached by **a click on a link of the same origin**:
  `hasBeenActive` is true and an `AudioContext` runs from the first script
  on, with no input on that page. Firefox does not. A typed navigation
  carries nothing on either engine, also when the page before it had been
  clicked on. The self-test loads the probe by a typed navigation; a probe
  that says it came from its own origin (by its referrer) is not judged.
- A person can allow autoplay in a browser's settings, and then sound
  starts on a page nobody touched. Sound that may start by itself is
  therefore a warning and never a failure. (The Camoufox build ships with
  autoplay allowed; what that looked like and what the engine does about
  it is in `engine-firefox.md`. With Firefox's default in place no way
  of reaching a page that was measured starts an `AudioContext` in
  Firefox without input: typed, by a link, or back in history.)

A probe page that leaves out a value the page of this version sends (a copy
on a static host that nobody updated) fails the self-test: `probe.complete`
names the values, and the checks that need one fail too, so that nobody
trusts a check that did not run. Such a page cools every persona it judges:
update the copy (`tests/fixtures/site/probe/`) before you update Kage.

## Moving to a new Chrome

A Chrome bump is a dedicated change (`docs/versions.md`,
fingerprint-critical).

1. Take the version and the package checksum of the new stable:
   `CHROME_VERSION` and `CHROME_SHA256` in
   `deploy/docker/sidecar.Dockerfile`. The image build and
   `scripts/setup-chrome.sh` both read these two lines.
2. `just setup-chrome`, then `just test-node`. The engine's integration
   tests fail if the installed Chrome is not the pinned one, and re-check
   the coherence bar, the header order, the captures and the launch
   switches on the new build (a switch can change its meaning between
   majors: run the reference page of the switch audit against a stock
   Chrome of the new build, "How Chrome is started").
3. `just capture-browser-fingerprint` records
   `tests/fixtures/fingerprints/browser/chromium-<major>.json`. Then follow
   "A new browser major" in `docs/runbooks/fingerprint-echo.md`: the new
   major joins `VERIFIED_MAJORS` or `BROWSER_ONLY_MAJORS`, with the reason.
4. Set `engines.chromium.browser_major` in the deployment.
5. Run the self-test against your own pages, and the live suite once with
   `KAGE_LIVE_RECORD=1` after reviewing its findings.
6. Update `docs/versions.md` and the changelog.

A persona keeps its fingerprint document across the bump: the document
holds no browser version of its own to apply, the version is always read
from the installed Chrome.
