# Runbook: the Firefox engine

How the Firefox sidecar makes a persona, what was measured before it was
allowed to claim Windows and macOS, what its container needs, how to move
it to a new Camoufox build, and what a replacement of the engine must
implement. Spec §10.3 to §10.5 and ADR 0008 are the contract; this page is
the practice. The Chromium engine's page is `engine-chromium.md`; what both
engines share (the self-test, captures, the behavior engine) is described
there or below and holds for both.

## What a persona is made of

A Firefox persona is Camoufox, a Firefox whose fingerprint is set inside
the browser's own code, headful on its own X display, with a persistent
profile and an authenticated proxy. No script of Kage's runs in any page.

| What a page can read | Where it comes from |
|---|---|
| operating system, `User-Agent`, `platform`, `oscpu`, `appVersion` | the persisted fingerprint: Windows or macOS (spec §6.1); Linux only when configured |
| screen, window size | the fingerprint, a real device's values; a window recorded wider than its screen gets the screen's width, and one that would cover the whole screen ends above the taskbar ("The window's place" below) |
| window position | where the pinned build can show it, not the recorded one ("The window's place" below) |
| work area (`availWidth`, `availHeight`) | what Firefox's baseline fingerprinting protection reports of any screen, as a stock Firefox 156 does: the screen less a taskbar of the claimed system (48 px on Windows, 76 px on macOS). The 152 build showed the fingerprint's own |
| time zone, languages, `Accept-Language`, `Intl` locale, position | the open request, always from Kage; nothing is looked up from the proxy's address |
| the browser's own language (`Intl`'s default, form validation messages, the PDF viewer) | the persona's Firefox UI locale, requested at startup: the build carries all of Firefox's language packs |
| `hardwareConcurrency` | the fingerprint; the browser also runs under a CPU mask of that size, at most the host's |
| WebGL vendor, renderer, parameters, extensions | a graphics card of the claimed system, for a new persona one that fits its processor, drawn from the launcher's table by the persona's seed |
| fonts | the claimed system's own font files, which the build ships, through a fontconfig file Kage writes per persona |
| audio variation | the build's own, from a seed drawn from the persona's seed: one stable device per persona |
| canvas pixels, text metrics | the host's (Mesa and FreeType), the same for every persona of a host: the 156 build no longer reads the per-persona canvas and font-spacing seeds (a known tell below) |
| media devices, `AudioContext` | one microphone, a camera on two personas in three, 48 or 44.1 kHz stereo: what a Firefox lists before any permission |
| whether sound may start by itself (`navigator.getAutoplayPolicy()`, an `AudioContext` before any input) | Firefox's own default: `allowed-muted` for media, `disallowed` for an `AudioContext`. The 156 build ships it, and the launch plan sets it as well, as a guard (the 152 build said `allowed`) |
| `navigator.doNotTrack`, `navigator.globalPrivacyControl`, `Sec-GPC` | Firefox's defaults (`"unspecified"`, `false`, no header): the engine never applies what the generator draws for them |
| WebGPU (`navigator.gpu`) | present on Windows claims and on macOS claims whose graphics card is Apple's, as in Firefox 156; `requestAdapter()` answers null, as on a machine whose GPU Firefox blocks |
| storage of a cross-site frame | partitioned, as in a stock Firefox (`network.cookie.cookieBehavior` 5; the 152 build had 4, which showed a frame its site's first-party cookies and storage) |
| cookies, storage, history | the persona's profile directory |
| WebRTC | no candidate at all: gathering completes with none, not even a host candidate as a `.local` name, and the offer's only address is `0.0.0.0`; nothing from a STUN server, no packet leaves outside the proxy (measured in QA round two, ssrf-04, and held by the parity suite in both engines since F183) |

What stays the image's whatever the persona claims, recorded in the
fingerprint as `host_bound`: pixels are drawn by Mesa (`webgl_rendering`)
and text is rasterized by FreeType (`text_rendering`).

### How it is launched, and why not by the launcher

The launcher, camoufox-js, supplies the parts: real-device fingerprints
(the same generator the Chromium engine uses), the mapping from a
fingerprint to the browser's configuration, the font lists and the WebGL
table. Kage does not call its `launchOptions`:

- It draws six random values on every call and is asynchronous, so the
  seeded swap that makes generation reproducible cannot wrap it. A persona
  opened twice would be two devices.
- With the pinned build it points fontconfig at a directory that does not
  exist (`fontconfig/win`; the build has `fontconfig/windows`). No
  fontconfig file is read then, and `serif`, `sans-serif` and `monospace`
  all become one font, which no browser shows.
- It decides the claimed system by parsing the `User-Agent` with
  ua-parser-js; see ADR 0008 and "The ua-parser-js override" below.
- By default it downloads uBlock Origin from addons.mozilla.org at the
  first launch, from the sidecar's own address, and loads it.

Instead, `POST /v1/personas/generate` builds the complete configuration
once (`generateFingerprint`, engine-firefox) and stores it in the
fingerprint document, and every open is a pure function of that document,
the request and the build (`launchPlan`): the `CAMOU_CONFIG_<n>`
environment variables with the configuration as far as the build reads it,
the `CAMOU_PREFS_<n>` variables with a few preferences, which the build's
`camoufox.cfg` applies at startup (the driver sets them again once the
browser runs), the proxy, and the persona's fontconfig file. What the
build does not read is left out: the keys its `properties.json` declares
`removed` (ten of the generator's: the canvas and font-spacing seeds and
offsets, `disableTheming`, the WebGL context attributes, and
`navigator.product`, `appCodeName` and `appName`), and the two privacy
signals (`NEVER_APPLIED`, `launch-plan.ts`), which the generator draws
for nearly every device and a stock Firefox sends only when its user turns
them on. A stored document keeps its bytes: what is left out is decided at
every open, so the next build's removals are handled the same way.

**The window's place (F298, F302).** The generator's devices have windows
the pinned build cannot show as recorded. Every plan therefore places and
sizes the window as the build can show it (`shownWindow`,
`launch-plan.ts`). The owner decided this on 2026-12-23 for new and stored
personas alike. A stored persona's document
keeps the recorded window; what a site sees changes once, at the
persona's next start, as when a person moves a window.
`window-place.integration.test.ts` holds that the place, the mouse and the
size agree, in a page and in a frame, also in a profile that ran before
with another window. What is left of F302 waits for a build of Firefox 159.

A window that would cover the whole screen ends above the taskbar, as a
maximised one does: its height is the screen's less what the claimed system
keeps free (`TASKBAR_HEIGHT`, `launch-plan.ts`: 48 px on Windows, 76 px on
macOS, nothing on Linux). The owner decided this on 2026-12-27, for new and
stored personas alike, and nothing in the database is changed. It concerns
the personas whose recorded window, without a maximised one's frame, covers
the screen: with `camoufox-js` every Windows persona of 1600x900 (the window
is 1600x852 now) and every macOS one of 1680x1050 (1680x974), with the second
generator some of 1920x1080 and of 2560x1440. A site sees such a stored
persona's window change its size once, at the first start with this version;
it stays so from then on. Every other window keeps its size.

The fontconfig file is the build's own for the claimed system with two
changes: the font directory is absolute, and for Windows and macOS claims
hinting is off, because those systems lay text out with the fonts'
fractional advances and whole-pixel advances are FreeType's signature. Not
verified against a real Windows Firefox, since Kage has no Windows machine.

More settings differ from the launcher's or the build's defaults, each
for a measured reason: no addon is loaded; `history.length` and the size
of the page area are never set, they are the tab's and the window's own;
sound waits for the user (`media.autoplay.default` is 1, Firefox's
default); the browser speaks the persona's language (below); WebGPU is on
where Firefox 156 has it; and the memory cache and compression
dictionaries (`browser.cache.memory.enable`,
`network.http.dictionaries.enable`) are on as in stock, where the build
turns them off. The 152 build also needed its window theming off (its
toolbar was 51 px high, a stock Firefox's 85, and a page reads
`outerHeight - innerHeight`); the 156 build's is 85 by itself.

The last one was found in M5.1. The build's `camoufox.cfg` sets
`media.autoplay.default` to 0, "allow autoplay". Measured with nothing
driving the browsers (each started with an address on its command line,
with a sound server): on an untouched page a stock Mozilla Firefox 152.0.4
answers `navigator.getAutoplayPolicy("mediaelement")` with `allowed-muted`
and `("audiocontext")` with `disallowed` and keeps an `AudioContext`
suspended; the build as it ships answers `allowed` twice and lets an
`AudioContext` run 300 ms after `load`. A person can choose that in
Firefox's settings, so it is no impossible value, but it is not what a
Firefox says that nobody configured, and every Firefox persona would say
it. With Firefox's default in the profile's preferences a persona
answers as the stock browser does in every value measured, and a click
through the display lets an `AudioContext` run. The parity suite asserts
the answer (it needs no sound device) and the probe warns for it
(`automation.audio_autoplay`). The 156 build ships Firefox's 1 by
itself; the launch plan keeps setting it, as a guard, so that a later
build that changes it again is still answered as Firefox answers.

**The browser's language.** The 156 build carries all of Firefox's
language packs and reads `intl.locale.requested` at startup only. The
launch plan requests the persona's Firefox UI locale through
`CAMOU_PREFS` (`firefoxUiLocale`: the full tag where Firefox ships one,
`en-GB`, `pt-BR`, `es-MX`, `sv-SE`, …, else the language, `de` for
Germany and Austria; checked against the build's `res/multilocale.txt`,
`en-US` when the build has neither). Measured: set through the driver
alone, `Intl` moved but the browser's own messages stayed English; at
startup both are the persona's. A stock Firefox of a country's language on
a system of that country reports the regional tag (`de-DE`, `fr-FR`,
`it-IT`, `en-GB`), which is the persona's locale; the probe judges
`Intl`'s language against `navigator.language`'s
(`coherence.intl_language`, hard).

### The second generator (F63, ADR 0019)

**Best left off until the Camoufox pin moves to a Firefox 159 build.** The
pinned build cannot show every window as it was recorded ("The window's
place" above). This generator refuses devices with another one, which leaves
it fewer to choose from, and it makes no macOS persona (the owner,
2026-12-23).

`engines.firefox.generator: camoufox` makes **new** Firefox personas that
claim Windows with the generator of Camoufox's own launcher instead of
`camoufox-js`. In compose, `KAGE_FIREFOX_GENERATOR=camoufox` in `deploy/.env`
sets it for kage and for the sidecar, then:

```sh
docker compose -f deploy/compose.yaml up --detach kage browser-firefox
```

`just dev` gives the same variable to the sidecar and to the `kage serve` it
runs on the host.

`kage config check` says which one is set (`firefox_generator`), and
`kage persona show` which one made a persona: its `tables` are `camoufox-v1`
instead of `v1`.

- **No persona that exists changes**, in either direction, and none is
  replaced. One that is made again because its declared country or locale was
  corrected keeps the generator it had, unless it claims macOS from then on.
  `kage persona regenerate` makes a new persona, so it follows the setting, and that persona starts from nothing:
  do not replace a pool to get there.
- **What differs on a page:** a list of fonts per persona instead of one per
  system, speech voices where there were none, and windows that differ between
  two personas with one screen.
- **macOS personas are not covered.** They go on being made by `camoufox-js`,
  whatever is set: `kage persona show` says `v1` for them, and kage logs once
  when it starts "engines.firefox.generator makes no macOS personas", if the
  mix asks for any.
- **What it cannot make either:** Linux personas (kage refuses to start with a
  mix that asks for firefox on linux) and the screens 1600x900 and 3840x1080.
  The shares of the others grow: 70 % of the Windows personas have 1920x1080
  then, instead of 60 %.
- **A refused seed.** The generator takes a recorded device as it is or
  refuses it. After twenty refused devices the answer is `invalid_request`
  with the checks and their counts, and kage asks again with a new seed at the
  next sweep, never the other generator. It is rare: one
  `persona_generation_failed` alert with that message that the next sweep
  clears is such a seed. When it stays or comes back, the model or the package
  changed.
- **Voices** are of the persona's first language, or the English ones where
  the launcher has none of it, and stay as they were made (ADR 0019).
- **The model has to be there to build.** The Firefox image and
  `just setup-camoufox` fetch it whatever is set. When its release is gone,
  the pinned archive has to be found again (by its checksum,
  `docs/versions.md`) before either can be built from nothing.
- **"the generator `camoufox` has no usable model at …"** at the sidecar's
  start (the message names the file): the image was built without the model,
  or another one is mounted at `/opt/fpgen-model`. The sidecar ends, and its
  restart policy tries again. Rebuild the image
  (`just build-images browser-firefox`), or run `just setup-camoufox` on a
  machine without containers. With the default setting nothing looks for it.
- **Do not publish the image or the model** (ADR 0008, ADR 0019).

### What was measured (M5, 2026-10-09, on the 152 build)

Camoufox v152.0.4-beta.30 on Linux, claiming Windows and claiming macOS,
against the coherence probe (`tests/fixtures/site/probe/`):

- `userAgent`, `platform`, `appVersion`, languages, `Intl` locale, time
  zone and `hardwareConcurrency` are equal in the window, a same-origin, a
  `srcdoc` and an `about:blank` iframe, a dedicated worker and a blob
  worker; `oscpu` and `buildID` exist in windows only, as in every Firefox.
- `User-Agent` and `Accept-Language` are the claimed ones on the
  navigation, an iframe navigation, a `fetch()`, the worker script request
  and a worker `fetch()`.
- WebGL vendor, renderer, version, shading language, `MAX_TEXTURE_SIZE`
  and the extension count are equal in the window and in an
  `OffscreenCanvas` of both workers, and name the claimed system.
- The font families found by measuring text are equal in every scope,
  workers included, are the claimed system's (Segoe UI, Calibri, Consolas
  …; Helvetica Neue, Menlo, Lucida Grande …) and include no Linux family.
- `navigator.webdriver` is false, getters are native, the console is not
  read in a way a page can notice.
- TLS, HTTP/2 and the header order are those of a stock Mozilla Firefox
  152.0.4 measured against the same echo (`docs/runbooks/fingerprint-echo.md`).
- One fingerprint opened twice shows the same canvas pixels, audio hash,
  fonts, WebGL and geometry.

The parity suite keeps all of it (`engine parity: firefox`, "passes the
coherence probe …", "shows the same browser on every open …").

### What was measured again (Camoufox 156, 2026-10-18)

Camoufox v156.0.1-beta.39, four personas (two claiming Windows, two
macOS), against the same probe and against a reference page that reads
about 80 values a page can read without input or permission, next to
Mozilla's own Firefox 156.0.1 and 152.0.4 that nothing drives:

- The coherence bar holds as on 152: 0 failures and 0 warnings in the
  window, the three kinds of iframe and both workers, for every persona.
- Four things a page could read of the 152 personas are gone, each now as
  in stock Firefox: a `new Worker("chrome://juggler/content/content/WorkerMain.js")`
  throws (hCaptcha's probe; `automation.driver_worker`), a cross-site
  frame sees no first-party storage (`cookieBehavior` 5), `window.open()`
  without activation is blocked, and no page has the 15 extra `set…`
  functions (`setNavigatorUserAgent`, `setTimezone`, …;
  `automation.extra_globals`). The parity suite states the storage and the
  popup cases.
- Firefox 156 itself: `RTCRtpReceiver.getCapabilities('video')` lists
  H264, and a few new interfaces exist (`IDBRecord`,
  `PictureInPictureEvent`, `RTCIceCandidatePair`), as in stock.
- TLS, HTTP/2 and the header order equal a stock Firefox 156.0.1 against
  the echo (JA4 `t13d1517h2_8daaf6152771_3cbfd9057e0d`: Firefox 156 dropped
  the cipher suite `c00a`); `Accept-Encoding` is `gzip, deflate, br, zstd`
  as in stock.
- Fonts: each of the 107 Windows families of the launcher's list has a file
  in the build; of its 573 macOS families 6 have none (152: 69).
- The built-in add-ons (`webcompat` 156.1.0 among them) are active as in
  stock, so Mozilla's site interventions apply as for a user.
- A 152 persona's profile opened by 156 keeps its cookies and moves its
  `compatibility.ini` forward (Firefox then discards its startup cache by
  itself); opened by 152 again afterwards it gives no context within a
  minute (downgrade protection).

The preference table is `docs/evidence/camoufox-156-prefs-audit.tsv`,
made by `scripts/audit-camoufox-prefs.mjs`; the parity suite keeps what a
test can keep of the rest, and the reference page with its results is in
the milestone's hand-over evidence.

A Linux-claiming Firefox persona is possible but not in the default mix:
the build's Linux fonts are Tor Browser's bundle (Arimo, Tinos, Cousine,
Noto per script) and nothing a Linux desktop ships, so the persona looks
like Tor Browser, not like Firefox on Ubuntu.

### What the generator's data is like

The fingerprint and the graphics card are drawn from the launcher's tables
of real devices, and the tables have their own shape and their own noise.
Measured in M5 over 200 seeds per system:

- Every document is different, but the choice is narrow: 6 screen sizes
  for Windows (1376x774 for 38 % of the personas, 1920x1080 for 31 %), 8
  for macOS, 5 to 7 graphics cards per system.
- 9 % of the Windows personas and 11 % of the macOS ones have a work area
  as large as their screen (no taskbar, no menu bar). The probe reports
  those as a warning (`environment.work_area`), never as a failure: such
  machines exist.
- The graphics-card table offers a Direct3D renderer for macOS (0.85 % of
  the draws) and a SwiftShader string for Windows (0.27 %). Direct3D exists
  on Windows only, and SwiftShader is Chrome's software fallback, nothing a
  Firefox reports. The engine never draws a renderer that names another
  system or that is a program (`plausibleRenderer`, engine-firefox).
- For a new persona a card is drawn that fits the processor: a computer with
  both was sold (`cardFits`, engine-firefox, with its sources; F303, owner
  decision, 2026-12-23). The cards that fit keep the launcher's proportions.
  A count the rule does not know leaves the draw as the launcher has it, and
  the sidecar logs `no computer Kage knows has this many processors`: add
  the count there, with its source. A stored persona stays as it is.
- **Touch screens (F62).** `camoufox-js` draws 0 touch points for 88.6 % of
  its Windows devices, 2 for 8.6 % and 1 for 2.9 %, from few records. A
  Windows touch screen has ten, so the launch plan sends 10 for each of the
  others (`shownTouch`), and a page reads 5: Firefox 156 collapses every
  count above one (`nsRFPService::CollapseMaxTouchPoints`, on by default),
  and the build passes its own through the same function. How many personas
  have a touch screen stays as the generator draws it. With one, the build
  adds `TouchEvent` and `(any-pointer: coarse)`; `(pointer: fine)` stays and
  `ontouchstart` is absent, as on a Windows touch laptop. All of it by
  Mozilla's source and the build's patches, not measured on a real Windows
  or Mac Firefox.
- **The colour gamut of a Mac (F62).** A macOS persona with a colour depth of
  30 does not match `(color-gamut: p3)`, and that is no tell: no Firefox 156
  does. `Screen::GetColorGamut` (`widget/Screen.cpp`) answers sRGB on every
  system until Mozilla's bug 1771373 is done. By Mozilla's source, not
  measured on a real Windows or Mac Firefox. Look again when a new build
  comes.

M6 decides whether a pool of twenty personas needs more variety than this
(a screen constraint per persona is the lever that exists).

### User activation and the driver (ADR 0011)

The driver inside the build (Juggler) used to run every evaluation of a
page as user input (`setHandlingUserInput(true)`,
`notifyUserGestureActivation()`), so that a page nobody touched read
`navigator.userActivation` as active about 300 ms after `load` (measured
in M5). Upstream took both calls out in Camoufox pull request 779; the 156
build lifts the popup blocker for an evaluation through
`docShell.driverPopupsAllowed` instead, which grants no activation, and
since pull request 852 Juggler is no `chrome://` package a page can name.
M5.1 had backported the fix into the 152 build's `omni.ja` (ADR 0010,
superseded).

The driver also kept every page focused and active
(`docShell.overrideHasFocus`, `docShell.forceActiveState`, set on every
top-level page in `modules/juggler/content/main.js` as the browser
starts, driven or not): a page read `document.hasFocus()` true and
`visible` while another tab was in front, and heard no `blur` and no
`visibilitychange` (F282). Since ADR 0021 `scripts/patch-camoufox-juggler.mjs`
takes the two statements out of the pinned build's `omni.ja`, in the image
build and in `just setup-camoufox`, as ADR 0010's tool did for 152. It
also adds `this._linkedBrowser.focus();` to `activateAndRun` in
`modules/juggler/TargetRegistry.js`, the function that puts a tab in
front: Camoufox lets the page of a window that just opened take the
focus, and the window before forgets what had it, so that raising it was
not enough. That page takes the focus some 55 ms after its window is
shown; a flow back at its page earlier puts the page in front again, three
times a go at most, while it has no focus. Three statements more stand in
`onOpenWindow` of the same file, for every browser window, in the room of
its comments: a print of the browser's own shortcut goes silently into
`keys-<tab>.pdf` (F445), `resizeBy` does nothing while the window has the
whole screen, which the build's own script would take back in a window's
first five seconds, and a window that opens behind the menu bar is moved
below it. The last one reads the bar's height from the preference
`kage.menu_bar`, which the launch plan sets for a macOS persona (25) and for
no other; without it the statement does nothing. The display keeps every
window below the bar as well (`x11/desktop.ts`), but a page that opens a
window goes on before the display can have moved it. Where the page itself
places the window behind the bar, the display alone moves it: Firefox puts it
there after the statement ran. None of the three may move into the scripts
whose work it changes: a page can load what is below
`chrome://global/content/` and `chrome://browser/content/` and read its
functions, but no module of the driver.

- **The engine runs the changed archive only.** At start it hashes
  `omni.ja` against `CAMOUFOX_OMNI_SHA256`, the changed archive's;
  anything else, the build as released included, answers
  `browser_launch_failed`, "is not the pinned build's". Every machine and
  every development container that had the build at `/opt/camoufox` before
  the last change of ADR 0021 therefore runs `just setup-camoufox` once (it
  changes a released build in place and unpacks one with earlier changes
  anew, from `KAGE_CAMOUFOX_ARCHIVE` or a download of 1.3 GB; it needs `node`,
  and `sudo` where the folder is root's). A container made anew from an image
  that holds the released archive needs it again. The Firefox sidecar's image
  is rebuilt instead.
- **A profile's startup cache goes with the archive.** Firefox keeps the
  compiled scripts of its own code in the profile's `startupCache` and
  trusts them while the build's version and place stay the same. Measured:
  a profile first started under the released archive went on running the
  old `TargetRegistry.js` under the changed one, at every start, until the
  cache was removed. The profile's `omni.sha256` file (beside
  `user-data`) notes the archive it last started under; where that is
  another one or missing, the engine removes the cache before the browser
  starts and logs it. Nothing else in the profile depends on it. A browser
  started by hand on a persona's profile does not do this, and neither
  does a release before ADR 0021: going back to one removes the notes
  (`upgrading-an-engine.md`, "Going back").
- **The first page is a tab the driver opens.** The window the browser
  starts with has the keyboard focus in its address bar, so a page loaded
  there never had the focus once the driver no longer forced it; the
  engine opens the context's first page as a fresh tab, as it does for
  every later one, and closes the start's blank tab.

The parity test "reads a page nobody touched without granting it user
activation" says whether a build keeps the promise. The probe's check, and
the cases it must not be tightened to, are in `engine-chromium.md` ("The
probe's check").

### Known tells (not solved here)

- With `camoufox-js`, no speech synthesis voices (`speechSynthesis.getVoices()` is empty); a
  Windows or macOS Firefox has the system's. The 156 build reads a
  `voices` key; it needs voice data per system (a follow-up).
- **The canvas is the host's.** Pixels come from Mesa and glyph shapes from
  FreeType under a Windows or macOS claim, and the 156 build no longer
  varies them per persona: every Firefox persona of a host draws the same
  canvas and measures text the same, as every Chromium persona already
  does. That is a pool-level risk: personas of one host share one canvas
  hash while naming different graphics cards, which a vendor that knows
  which hash goes with which card, or that clusters hashes across
  addresses, can link. Accepted for 156 (ADR 0011); the field campaign
  measures how rare the hash is, and the answer, if one is needed, is a
  real GPU or per-persona rendering, never noise. WebGL pixels were and
  are the host's (`host_bound`).
- No Widevine: `requestMediaKeySystemAccess("com.widevine.alpha")` fails
  with "EME has been preffed off", where a desktop Firefox fetches the
  module at first use (a follow-up: the preference and a download through
  the proxy).
- `pageshow.persisted` is never true after back and forward: the driver
  turns the back-forward cache off (upstream's own list of what remains
  visible, row 106), and `camoufox.cfg` does too.
- Every PNG a canvas exports carries a 16-byte `deBG` chunk that differs
  per browser session. A stock Firefox 152 writes it too: it is Firefox's
  own, not a mark of this build.

**Preferences a page or a server can see.** The build's `camoufox.cfg`
and Kage's launch plan differ from a stock Firefox 156.0.1 in 23 values a
page or a server can see (of 401 that differ in all; the rest are
the browser's own interface, its background services and what the driver
needs). Each is kept for the reason given, and the whole table, with the
source of every row, is `docs/evidence/camoufox-156-prefs-audit.tsv`.
`focusmanager.testmode` is back at the stock `false` since the review of
#115 (with it on, Firefox composed no dead key): the driver loses Juggler's
focus emulation, so its `fill` and `bringToFront` now act on the real
X focus, which the engine gives the browser's window as a window manager
would.

| Preference | stock | persona | who can see it | why it stays |
|---|---|---|---|---|
| `browser.sessionhistory.max_total_viewers`, `fission.bfcacheInParent` | -1, true | 0, false | a page (`pageshow.persisted`) | the driver turns the cache off anyway |
| `fission.webContentIsolationStrategy` | 1 | 0 | a page, by timing (no out-of-process iframes) | Playwright needs it, per upstream |
| `dom.input_events.security.minNumTicks`, `.minTimeElapsedInMS` | 3, 100 | 0, 0 | a page, only with input within 100 ms of an element appearing | the driver needs it; the hand rests longer than that |
| `webgl.forbid-software`, `webgl.force-enabled` | true, false | false, true | a page | the claimed graphics card must have WebGL on the image's software renderer |
| `media.peerconnection.ice.default_address_only`, `.proxy_only_if_behind_proxy`, `.proxy_only_if_pbmode` | false | true | a page (CreepJS says WebRTC "blocked") | no packet leaves outside the proxy (spec §10.3) |
| `gfx.bundled-fonts.activate` | -1 | 1 | a page (fonts) | the claimed system's fonts |
| `dom.push.connection.enabled`, `dom.push.serverURL` | true, Mozilla's | false, empty | a page, only after a notification permission | no connection to Mozilla's push service from the persona's address |
| `browser.safebrowsing.{malware,phishing,downloads,blockedURIs}.enabled` | true | false | Google only | no list updates or lookups from the persona's address |
| `network.http.http3.enable` | true | false | a server | no UDP outside the proxy; behind an HTTP proxy a stock Firefox does not use HTTP/3 either |
| `print.always_print_silent` | false | true | a page that calls `print()`: no dialog | the PDF capture |
| `intl.accept_languages`, `intl.locale.requested` | `und`, empty | the persona's | a page and a server | the persona's languages |
| `dom.webgpu.enabled`, `gfx.blacklist.webgpu` | Linux's | Windows' (on Windows and Apple-GPU macOS claims) | a page (`navigator.gpu`) | what Firefox 156 has on the claimed system |

## Input: the display's mouse and keyboard

Neither engine sends human input through its driver. The behavior engine
(engine-core, spec §10.4) uses the XTEST extension of the context's own X
display, so the browser receives a mouse and a keyboard the way it does
from hardware. Measured on a page that records every event: input the
Firefox driver synthesizes has an empty `pointerType` on every pointer
event; both drivers scroll in one instant jump with one wheel event of the
requested size, type capitals without a `Shift` key, and hold every key
exactly as long as the pause to the next. Through the display none of that
shows: `pointerType` is `mouse`, a wheel notch is the browser's own (114 px
in Firefox, 120 in Chrome) with its smooth scrolling, modifiers are keys.

- A persona with a Mac has a Command key, the left Windows key of its
  display, and Firefox takes its shortcuts with it
  (`ui.key.accelKey` 224, Firefox's own value on a Mac), so the hand selects
  all with Cmd+A (F529) and prints with Cmd+P (F564). Every other persona
  keeps Ctrl. A `back` is Cmd+[ there where the layout has the `[` without
  another key, and else Alt and the left arrow, as for everybody (F576).
- The keyboard layout of the display is the persona's: `setxkbmap` with
  the layout of the request's locale and the system the persona claims,
  by language and country (`de`, `at`, `fr`, `gb`, `ca(fr)` for `fr-CA`,
  `ch(fr)` for `fr-CH`; for Romanian `ro(std)`, Windows' default, where
  the persona claims Windows or macOS, and `ro` where it claims Linux;
  spec §10.4, ADR 0015), so `KeyboardEvent.code` relates to `key` as on
  that country's keyboard.
- Firefox composes a dead key with the next letter (`´`, `e` as `é`), as
  Chrome does, since the review of #115. Up to then it did not: the
  build turns `focusmanager.testmode` on (as Playwright does), with which
  Firefox never gives its input method the focus, so every letter a dead
  key makes was lent a key with no `code`: on a Quebec persona `à`, `è`,
  `ù`, `ç`, `ê` in every sentence. Kage now turns the preference off
  (`basePreferences`), and gives every window the display's focus as it is
  shown, from before the browser starts, as a window manager does. Both are
  needed: the display says that it has a desktop, so Firefox waits for one
  to give a window the focus, and one that had it only after the first tab
  had opened composed nothing (measured: `´` and `e` gave `e`, typed with
  `xdotool` too). Since F271 and F281 `WindowFocus` (engine-core
  `x11/focus.ts`) knows the window of the open tab: the one shown at the
  launch, then the one shown since each fresh tab was asked for (Juggler's
  `newPage` opens a top-level window of its own: measured, one shown
  window before, two while both are open; of the window before's size
  where a page opened another meanwhile). That window, not the largest, is
  raised, just above the highest normal window and below the browser's own
  menus and lists, and given the focus after every fresh tab, when a tab
  or window a page opened closes, and as a flow goes back to its page
  (`front()`): with no window manager a window a page opened at its own
  size stayed above the page and took the flow's click and keys (F281).
  Where the tab's window went, the largest shown takes its place, with a
  warning. It is best-effort and bounded, the connection to the display
  included: 2 s at the launch, 0.5 s for a focus, 1 s for a fresh tab's
  window, after up to 0.5 s to list the windows there before; a display
  that does not answer or no window shown is a warning
  in the log, and none of it fails a launch or a request.
  `document.hasFocus()` is `true` on a page nobody touched, after a
  window the page opened, and after one closed outside a flow (parity). The
  events are those of Firefox on Linux with GTK's input method: `Dead`
  for the dead key, which opens a composition showing the accent, then
  the letter's key named as the plain letter (`e` on `KeyE`, no
  `keypress`), which ends it empty, and the composed letter inserted as
  text. Stock Firefox 156.0.1 and the bare Camoufox build gave exactly
  these events when typed into with `xdotool` (F228; spec §10.4). To
  measure it again: Xvfb started with `-noreset` (without it the server
  forgets `setxkbmap`'s layout when its last client goes), the browser
  with a fresh profile and nothing driving it on the fixture's `/input/`,
  its window given the focus (`xdotool windowfocus`), the field clicked,
  the keys sent with `xdotool keydown`/`keyup` by key symbol, and `F9` to
  post the page's report to the fixture server (`POST /__kage/report`,
  read back from `GET /__kage/reports`).
  `xdotool` presses AltGr on key code 92, which a page hears with no
  `code`, where a keyboard's right Alt key (108, `AltRight`, Kage's) is;
  and it takes a symbol from the first key that has it (`^` from AltGr
  and `ä` on the German layout): compare the composition events, not
  those keys. Firefox
  on Windows or macOS, which most Camoufox personas claim, would name the
  second key `é` (not measured here, no such host): that difference is
  left, and it is smaller than a key no keyboard has.
- The display gives a window the whole screen when Firefox asks, and its
  place back afterwards (engine-core `x11/desktop.ts`); Firefox asks only a
  desktop that says it does. The build's window script would undo that in a
  window's first five seconds, so this needs the driver's statement of ADR
  0021's addition: never run one without the other. No work area is
  announced here, and none may be: a page would read it.
- A character the layout cannot produce, with a key or a dead key, is
  typed through a spare key lent to it before the text's first key, so
  its press is as prompt as any other and held as long (`ñ` on a German
  layout, `Ç` and `œ` on AZERTY, Cyrillic). A page sees it with its own
  `key` and an empty `code`: the tell left (QA round three, browser-07;
  spec §10.4). The German layout has twelve
  such spare keys; a text with more distinct characters of this kind has
  them lent again as it is typed (F229), and each is held as long as any
  other (measured with twenty-five letters; spec §10.4).
- A page whose stylesheet is on its way is blank and hears no key, as in
  Chrome. A `press` waits until the page shows something, for as long as the
  step has time, and fails then (F555).
- A persona has a motor profile, drawn once from its seed
  (`motor-profile-v1`): how fast it aims (Fitts' law), where its speed
  peaks, to which side its paths bend, how often it overshoots, how long
  it rests before a click, its typing cadence, reading speed and dwell.
  A request has its own stream from the persona's seed and the request's;
  the result returns that seed and the profile's id (`behavior.seed`,
  `behavior.profile_id`), with which a run can be replayed on the same
  sidecar version: a fix may move the draws of a stream while the profile
  and its id stay (the review of #115 did), and nothing in a result names
  the sidecar's version.
- Since F244 a lent capital (`Ñ`; `Ç` on AZERTY, where `ç` keeps its own
  key) is lent its small letter's key, which carries both, and typed with
  `Shift`: the page sees `shiftKey` as for any capital, and still an empty
  `code`. `^` and `` ` ``, which the German layout has only as dead keys,
  are the dead key and the space bar, as in Chrome. A typo slips onto a
  key next to the one meant on the persona's layout, and a `\r\n` is one
  `Enter`.
- A navigation without `behavior` sends no input at all. Kage asks for
  human behavior on every level-3 visit (a dwell drawn around the
  persona's own and sent as `dwell: "fixed"`, a scroll depth, wander): a
  page load with no scroll and no dwell is not a person's. A level-2 visit is such a load on purpose (`behavior.mode:
  "still"`, the policy's dwell, no input); the caller asked for it by
  name ([levels-and-egress.md](levels-and-egress.md)).
- Flow steps with `human: false` are done by the driver and are visible to
  a page as such; they are for pages known not to look. One more way to
  see it since M5.1: at the `mousedown` of a driver's
  click the page still reads `isActive` as false, and as true at `click`;
  for a click through the display it is true at `mousedown`. And an
  `AudioContext` made after a driver's click stays suspended, where one
  made after a real click runs.
  Such a click may take ten seconds longer than usual: where a window of
  Firefox's comes over the page right before the driver presses (its choice of
  an app for a `mailto:` link, say), the page hears neither the press nor the
  release, and the driver waits 5 s for each (`kAckDeadlineMs` of its
  `MouseDispatch.js`; one of 48 such clicks, F685). The step then ends as it
  does otherwise, within its `timeout_ms` where that is long enough.

Entry (`behavior.entry`): without one a navigation is typed, with no
`Referer`. With one, the persona clicks the link to the target on
`from_url`, a page its tab holds: the open one, or one at most `max_backs`
entries before it, which it goes back to with the keyboard first. The
`Referer` is whatever the browser sends for the click; none is ever
forged. The tab does not hold the page, or the page no link a reader could
click: the address is typed (`fell_back`). An error or a wall on the page
that holds the link is `blocked`; nothing is clicked on it and nothing
typed after it.

## The self-test on Firefox

`kage selftest browser --engine firefox` and the live check work as on
chromium (`engine-chromium.md`, "Checking a persona: the self-test"),
the second load of a page whose navigation failed included: a page run by
others may see the exit address twice in one run, and the page's report
says so (`attempts: 2`). What
the two third-party pages show of a Firefox persona was recorded live on
2026-10-18 on Camoufox 156 through two proxies, one stand-in claiming
Windows and one macOS (`tests/fixtures/selftest/firefox-156-live.json`,
34 checks, all passed for both, score 100; judged first against the 152
baseline M5 recorded on 2026-10-09, which it replaces):

- bot.sannysoft.com paints its row "Chrome (New)" red. The page was
  written for Chrome, and a Firefox has no `window.chrome`: every real
  Firefox user gets that red row. The judge reads the row by the browser
  the page saw: on a Firefox, missing passes and present fails hard.
  Every other row is green, the canvas row (`TRANSPARENT_PIXEL`) included.
- CreepJS: `headless` 0 %, `stealth` 0 %, `like headless` 6 %, for both
  claims; above 10 % it is a warning
  (`selftest.browser.like_headless_warn.firefox`, `engine-chromium.md`). It names no anti-fingerprinting mode (its "resistance" entries
  stay unknown), calls the Windows persona's fonts "Like Windows 11" and
  the macOS persona's "Like undefined" (its classifier has no Mac entry
  that matches; the families are macOS ones), and reads the same
  language, time zone, system and graphics card in a service worker as in
  the window.
- CreepJS prints "blocked" for two things. WebRTC: no host and no STUN
  candidate, which is the confinement of spec §10.3 at work. Speech
  synthesis: no voices, the known tell above.

## Captures on Firefox

| Capture | How | A page can notice |
|---|---|---|
| DOM, title, text, storage | read in the driver's isolated world | nothing: a read grants no user activation |
| raw body, headers, redirects, XHR and fetch bodies | network events | nothing |
| the head of a page the browser keeps | the document's answer as the driver reports it, noted in the persona's profile (`kept-heads.json`) | nothing: the engine reads and writes the file, never the page |
| console | the page's `console.*` calls and uncaught errors, reported by the browser to its driver | nothing (the probe's console check stays at zero) |
| screenshot, viewport or full page, a flow's too | drawn from the browser side, as the page is: a blinking text cursor may be in the picture | nothing: no event, no change of its document or fields (F354) |
| full-page screenshot of a page over 32,767 pixels a side, or 472,907,776 in all | refused by the driver before it draws, then taken of the first part, at most 32,767 pixels a side and 48,000,000 in all (1920 by 25,000); `capture_notes` says `cut` and both sizes (F333) | nothing beyond the row above |
| screenshot as WebP | Firefox encodes PNG and JPEG only: a PNG is written and the artifact says `image/png` | nothing |
| PDF | `Ctrl+P` on the display's keyboard, `Cmd+P` for a persona with a Mac (F564); the profile prints silently into a file in the browser's own temporary directory | `beforeprint`, `afterprint`, and the two keys of the shortcut, as when a person prints |

A document that did not come is stopped when its time is over: with its
request where that is so by then (the request's own load ran out of its
time, 10 s have passed since it was asked for, or the caller of a flow, a
navigation or a self-test went away, F277),
else 10 s after it was asked for, unless the next request has the tab by
then (F261, spec §10.6). A flow waits for what its last step began only as long
as its capture does (spec §10.5), so it may be the second: a form's answer may still come, and where the site
hangs up instead, Firefox's own further tries (ten in all) go on until
those 10 s are over (after the flow's end 8 requests, 0.7 s apart, at a
site that hangs up after 0.7 s, and 2 at one that does after 4 s; Chrome
is stopped at the first failure then). Juggler has no command for
a stop, so the engine evaluates
`window.stop()` in its own world, where a page's own `stop` is not the one
called. Without it Firefox went on waiting, and where the site closed the
connection after 4 s it asked again every 4 s (measured on 156). A load
that failed is not stopped: Firefox asks up to ten times within
milliseconds, shows its own page and asks for nothing more.

A page may be answered and not come: the driver names the answer
once its head is there, and Firefox shows the page before until it has
enough of the body. That page answers the reads of the tab meanwhile, but
the driver tells the answer's protocol only once the whole body is there.
So a navigation's request waits for it until its own time is over, 250 ms
at least and 10 s at most (F276), and then stops the load
(`window.stop()` took 2 to 6 ms there). A flow
ends with the page before, or the blank tab, as its final page, and stops
the load with its own end. A page whose whole body came is left alone,
though the driver reports it as shown only 7 to 61 ms later (2026-12-20).

A PDF's page is the paper a new Firefox prints on with "Save to PDF"
(F340). On Windows and macOS that is US Letter for everybody: the size in
the defaults of `nsPrintSettings`, to which neither system adds anything.
On Linux GTK says it by the country of the system's locale: US Letter in
the 14 countries Unicode's CLDR lists for it, A4 elsewhere. The engine sets
it by preferences (`print_paper_*` of the printer), since the browser runs
without a system locale and would take A4 for everybody.

They have an effect only because `screen.width` and `screen.height` are not
in the configuration the browser starts with: Camoufox gives the printing
device their size, too, and a PDF had pages as large as the screen. The
browser reads the size of its display instead, which is the persona's
screen, and `screen.*`, the media features and `avail*` are what they were
(16 comparisons of about 195 readings each, all screen classes of Windows
and macOS, 2026-12-24). So no window may be larger than its screen:
`shownWindow` cuts one that is.

Of a page's own `@page` size a silent print takes the orientation alone, as
Firefox's own code does. Backgrounds are always printed. The request's
`format`, `landscape` and `print_background: false` are not honored on this
engine: they would have to be set as the browser starts. `capture_notes`
says so where the PDF is another than was asked for (`options_ignored`). A
page whose print styles load images of their own
gets its PDF once they came: Firefox makes the print's file only then, and
the engine waits up to 16 s for it (F345). Where one never comes the page is
kept without its PDF, `capture_notes` says so, and the browser is replaced
before its next request unless the file came by then. The PDF carries what
Firefox prints on every page by default: the title and the address at the top,
the page number and the date at the bottom (`print.print_header*` and
`print.print_footer*`, which Kage leaves alone).

The profile also names the file it prints into (`print_to_filename`, read
when the browser starts): a page's own `window.print()`, which the profile
prints silently, ends in it (`page.pdf`), and may land long after its page
went. Nobody reads that file. A print of the shortcut ends in `keys-<tab>.pdf`
beside it (the number the driver names the tab by: `mainframe-<number>`), since
the pinned browser puts that name in the other's place (F445, ADR 0021): only
Kage presses keys there. Firefox writes a print into a temporary file
(`[0-9A-Z]{6}.tmp` in its `TMPDIR`) and renames it when the print is done, so
that `keys-<tab>.pdf` is complete once it is there. The engine removes both
before the keys and as a print ends.

Firefox's `TMPDIR` and the printed files are both in one directory of the
browser's own, `/tmp/kage-print-<pid>-<8 hex digits>` (mode 0700), so that
the rename stays on one file system. It is removed when the browser closes
or fails to start; what a killed sidecar left is removed when the next one
starts, except a directory whose sidecar or browser still runs. In compose
`/tmp` is a tmpfs: nothing a page printed reaches a disk, and what is
there counts toward the container's memory. A page that prints itself in a
loop fills it, as before: 2.5 GB in a minute at most, measured with pages
of 20 large pictures. One bound: with more than 256 MB in the directory at
the end of an operation the browser is replaced before its next one. A
single operation is not cut off by it.

What a PDF goes through:

| Where | What is asked | Else |
|---|---|---|
| before the keys | the print before has its file, within the print's 18 s | no PDF: "the print before it is still running" |
| before the keys | the page takes the engine's listeners to the key and to `beforeprint` (asked twice) | no PDF: "the page went as it was to be printed" |
| before the keys | the page's window has them | no PDF: "a window in front of the page has the keys that print it" |
| before the `p` | no window and no tab came since the page's window had the keys (F572) | `Control` is let up, the page is put in front and the keys are pressed anew, once; then no PDF: "a window that came as the page was to be printed took the keys that print it" |
| after the `p` | the page was given it, where a window or a tab came meanwhile (F572) | 1.5 s later, with no `beforeprint` and no file being written, the same; where that made the PDF it is given, and the browser prints nothing more: "the key of a print went out twice" |
| after the `p` | the page did not keep them (`preventDefault`) | the page without a PDF: "the page kept the keys that print it from the browser" |
| after the `p` | the key was down for less than 500 ms | the PDF is given, and the browser prints nothing more: a key held for 660 ms is given to Firefox again, whose second print would come later |
| after the `p` | `keys-<tab>.pdf` is there, within the print's 18 s | no PDF: "Firefox wrote no PDF within 18000 ms", or, where the page began to be printed, "... made no file within ... ms: an image of its print may not have come" (F345) |
| when it is there | the file is whole (`%%EOF`) | no PDF: "Firefox gave the print up" |
| when it is there | the document that listens is still the open one | no PDF: "the page went as it was printed" |

The browser is one to replace only while the file of some keys is not there:
it may still come, in place of the next one's. That is so too for a page
that keeps the keys from the browser: it costs the persona one replacement.
What such a page prints itself is not taken for its PDF. The engine knows
that the page kept them only where the page's own window hears of the keys
after it: with a frame that has the focus and keeps them, and with a page
that stops the event for every other listener, the print waits its 18 s and
the navigation fails, to be tried in another browser.

The driver (Playwright) reports a tab only once its first document began.
Until then, and for good where the site answers a `204`, `pages()` does not
name it and it cannot be closed there. So the engine reads the driver's own
list, which has every tab from when the browser opens it, 10 to 60 ms before
its request goes out (`other-tabs.ts`:
`possiblyUninitializedPages()` behind the context and `closePage()` of
each). This is not the driver's public interface: with
another version of `playwright-core` the integration tests tell whether it
is still there.

Every request closes the tabs its page opened as it ends, those the driver
has not reported too, from the same list (F280): each is closed whatever
it waits for (`closePage(false)`, so its page's `beforeunload` is not
run), within 1 s. Where one stays, or the driver keeps no such list, the
browser is one to replace (`worn`). The driver reports a tab it never reported
as it closes, with its page closed; one the engine closed before Firefox said
its first document began is no page's then.

The engine hears of such a tab as Firefox opens it: Firefox tells the
driver (`Browser.attachedToTarget` on its root session, behind the
context), and the engine listens there too, after the driver's own
listener, for tabs of its context. A flow then looks at the tab
and goes back as in Chrome (spec §10.5): `bringToFront` puts its page in
front again. Measured on 156 with a page that reports, as they pass its
window (with `capture`), every `blur`, `focus`, `visibilitychange`,
`pagehide`, `pageshow` and, after the press, every pointer and mouse
event, and that looks at `document.hasFocus()` and `visibilityState`
every 50 ms, for a tab opened by a link and by `window.open` with and
without `noopener`: the page hears the pointer leave about 10 ms after
the press (`pointerleave`, `mouseout`, `mouseleave`, `relatedTarget`
null). Up to ADR 0021 it heard, as it was put in front, one `focus` at
the document, with no `blur` before it, and `document.hasFocus()` stayed
`true` and the page `visible` all along: Juggler forced both. Since then
it hears what a stock Firefox tells it (spec §10.5, F282): a `blur` at
the pressed element, the document and the window at the press, some
300 ms later a `visibilitychange` to `hidden`, and as it is put in front
a `visibilitychange` to `visible`, a `focus` at the document, the window
and the element, and the pointer come back at the same point
(`pointerenter`, `mouseenter`, `mouseover`; not in every look, F287).
Before F280 no `focus` came (0 of 4 in review), and the keys typed after
the look went into the empty tab; they reach the page now. A tab whose
site answered gives the same: the context puts the page in front once
Firefox has hidden it, or after 700 ms (F533). A flow that did not look at
such a tab was back after some 50 ms, with no `visibilitychange`, and in 5
of 30 goes the page was then shown without the focus, which putting it in
front again did not give it; only another tab in front and back did. A tab
behind the page, whose site answers late with a field that asks for the
focus, can take it from the page as well; the context then gives the window
no focus for 0.5 to 1.4 s and gives it back, which does it (F668). A step
that still ends with `… stays in front of the flow's page` logs the warning
`a flow's page is not taken for the one in front`: `keys` says whether the
display's keys are the page's window's, `focused` and `shown` what the page
says of itself. The step that waits for the look fails
where `bringToFront` fails, and where the page then has no focus. Like the
list, this is not the driver's public interface: without it the log says
so as the context opens, and a flow does not go back from such a tab.

A window of its own size (`window.open` with a `width` or a `height`)
opens above the page. The context raises the page's window as the flow
goes back and gives it the focus (F281, spec §10.4 and §10.5), and the
page hears one `blur` and one `focus` of it, as a stock Firefox's does
under a window manager (F282, ADR 0021).

The `blur` comes from the display: `WindowFocus.watch` holds one
connection to the persona's X server, from before the browser starts until
the context closes, and gives each new window the X focus as it is shown (not
override-redirect ones), and the open tab's window where one goes and
no window has the focus. The same connection hears of a window as the
display makes it: the hand types and clicks no more until the page has the
keys again, since Firefox gives a key to a window it is still building
(98 of 113 were lost, F282). A step that fails with `something came in
front of the page as the text was typed` lost keys that could not be typed
again safely; the message says why, and never a letter. After a warning `the windows of the display could
not be watched`, or `… are watched no more`, a window which closes as it
loads may leave the page that opened it without a `blur`, and one that
had the focus as the watch ended leaves none with it until the flow's
page is next put in front. Before a flow goes back from a new window, the
context asks that window's page for `document.hasFocus()` (in the
driver's own world, which the page cannot see), for 500 ms at most: the
page takes the focus some 80 ms after the window is shown, also from a
window in front of it. The dialogs of `<input type=file>` and
`<input type=color>` are windows of the display too, with no page. The
colour's has the focus until the flow's page is put in front again, some
1.5 s later. The file's is modal: a flow's clicks and keys do not reach the
page behind it, nor a PDF's print, as before, and no window has the focus
while it is open. The persona closes it with Escape after a look of 0.7 to
2 s (F292): the window has the keys for that one press, and loses them
again where it stays. A step says `the window to choose a file in was
closed 3 times and is still in front of the flow's page` where it does not
go. A visit closes it too (F443); where it does not go, or the visit's time
ends first, the log says `the window to choose a file in stays in front of
the page of a visit`, and the hand's clicks and wheel are lost there. Both go with
their tab. To
see what Firefox does with its focus, start it with
`MOZ_LOG=timestamp,sync,Focus:5,WidgetFocus:5` and `MOZ_LOG_FILE`, and
look for `Lowered` and `Raised`.

The engine prints one page at a time (F252; the review of #116): a print
waits for the one before it within its own 18 s (its wait included, under
the session's 20 s limit for a PDF, so that it fails as "Firefox wrote no
PDF" and never as a stuck renderer). A print that ended before its
file is there (its step or request ended, or its keys failed after they
went out) hands nothing over, presses nothing more, and holds the next one
back until it has its file, never by the time alone; a print
asked for meanwhile waits within its own 18 s and then fails ("the print
before it is still running"), and one with less than 2 s left presses
nothing. One that has no file 120 s after its keys is lost: the browser
prints nothing more ("Firefox made no file of a print within 120000 ms of
its keys"). A browser that still owes a print once its operation ended is
replaced as its context is opened next, before the cookies of the
persona's http path go into it; a context that was busy then gets its new
browser as soon as that operation ended, and answers `context_busy` until
then, which Kage waits out. The sidecar logs it as a warning ("the browser
is replaced before its next operation", with the reason) and counts it in
`sidecar_browser_recycles_total`. A page that has the keyboard (a flow
clicked into it) and keeps `Ctrl+P` from the browser (`preventDefault`) is
one reason: its keys print nothing, and every operation that asked for a
PDF there costs one replacement. A browser that does not close within 15 s
as it is replaced fails the open, and the persona's context is not opened
again until it ended. A flow whose final page was to have a PDF that could
not be printed keeps the rest of that page, with `pdf` null and a warning
in the log ("a flow ends without the PDF it asked for", with the reason).

An error answer with an empty body (an empty `403`, as a provider's proxy
refuses a plain `http://` target) is replaced by Firefox's own page,
`about:neterror?e=httpErrorPage`, under the page's address, and Firefox
never fires `load` on it. The engine looks at `document.documentURI`
once an error answer to the document arrived and ends the navigation as
soon as it is Firefox's page: `navigation_failed` with the `status` Firefox
saw, nothing of its page kept, at once rather than at `timeout_ms`
(spec §10.2, F189). Over plain `http://` that is nobody's block (the
proxy may have answered); over `https` the status is the site's verdict, an
empty `403` its `forbidden`. Before 2.0.3 such a page was kept as the
document and judged the site's `forbidden` whatever the scheme.

Firefox shows its own page, and fires no `load`, also where a page sent
the tab on before its own `load` (a script setting `location`, a form
that submits itself) to an address where nothing answered, as Kage's
forwarder closes a plain request to an address it refuses. The engine
looks at the document once the tab was sent on from a page that answered,
and ends there: `navigation_failed` where the tab was sent, in a
fraction of a second. Before 2.0.4 the guard's end-to-end check saw the
`script` and `form` roads take the whole `timeout_ms` (60 s) to end
`ssrf_denied` (F200).

Headers. Firefox holds one value per header name, repeated lines joined
with `, ` (`Set-Cookie`, `WWW-Authenticate` and `Proxy-Authenticate`
lines with a line feed), and its driver (playwright-core 1.62.1,
`parseMultivalueHeaders`) splits every value at its commas and trims each
piece, keeping no copy as received, and `Set-Cookie`'s at its line feeds
too: a date came as two headers (`Tue` and `03 Nov 2026 20:00:00 GMT`), a
list as one per item. The engine joins consecutive pieces of one name
again with `, `, which gives the value as sent wherever a comma was
followed by one space (dates and most lists); `a,b` comes back as `a, b`,
which the driver's pieces no longer tell apart (F190). A value joined
with a line feed is then split there, one line each: two
`WWW-Authenticate` lines (`Negotiate`, `NTLM`) came as one value with a
line feed inside (QA round three, browser-01). A `kept-heads.json` written
before holds such values; they are read as the lines.

A page Firefox revalidates (it asks with `If-None-Match` or
`If-Modified-Since` and is answered `304`) shows the page it kept, but
Juggler reports only the wire's `304` and its few fields: it sends one
response event per request, at `http-on-examine-response`, and drops the
later `http-on-examine-merged-response` (Camoufox 156's
`modules/juggler/NetworkObserver.js`, `_sentOnResponse`). So the engine
keeps the head of every document its browser was answered with a
validator, in `kept-heads.json` of the persona's profile directory (next
to `user-data`, not inside it): the status and every field but
`Set-Cookie`, `Set-Cookie2` and the fields of one connection, the 300
pages answered last, none answered more than 30 days ago (Firefox drops a
cached page by the room its cache needs, not by age, and a page left a
month is rarely still there; where it is, a dropped head costs only the
wire's `304`), and none larger than 64 KiB, its names and values together,
which costs the same. It is read when the context opens and written whole (to a
new file, then renamed) when it closes. A `304` is reported as the kept
status with the kept head brought up to date by the 304's fields (RFC 9111
§3.2), as Chrome's debugger reports it, except those Firefox itself never
takes from a `304` (`nsHttpResponseHead::UpdateHeaders`): the fields of
the kept body and its validator (`Content-Type`, `Content-Encoding`,
`Content-Length`, `Content-Range`, `Content-Location`, `Content-MD5`,
`ETag`), the proxy's and those of one connection. A `304` that named
`text/plain` made an HTML page's result `text/plain` from then on, though
the tab rendered the kept HTML (QA round three, browser-03). A `304` whose
head is not kept is reported as it came (F178). The file holds what the
browser's own cache entry holds; it goes with the profile when a persona
is retired.

The kept page's body. playwright-core 1.62.1 refuses a body for any `3xx`
response ("Response body is unavailable for redirect responses"), the
wire's `304` among them, so `raw_body` of a revalidated page came back
null on Firefox (QA round three, browser-05). The engine reads it where
Firefox does: the page's entry in the browser's HTTP cache in the
persona's profile, `user-data/cache2/entries/<SHA-1 of the key>`. The key
of a top-level document under network partitioning is
`O^partitionKey=%28<scheme>%2C<site>%29,:<url>`, where `<url>` is the
address as Firefox gave it to the driver, but for its fragment (the engine
never respells it: Firefox keeps a quote in a query, which a URL parser
would encode), and the site is the host's registrable domain. The engine
tries the host's suffixes, longest first, and the unpartitioned `:<url>`,
and takes an entry only when the key it holds is the one asked for. As
measured on Camoufox 156 (F226, pages of every form through the test
proxy, the keys read from the profile): the port is never part of the
site, on a name or an IP literal; a host with no dot (`localhost`, an
intranet name) and a host that is a public suffix itself are their own
site; an IP literal is its own site, an IPv6 one in its brackets with its
colons written `+` before the whole is percent-encoded as the key's suffix
writes a value (`%28http%2C%5Bfd00%2B%2B1%5D%29`). An entry is the body as
it came over the wire (still content-encoded), then Firefox's metadata
(`CacheFileMetadata`, version 4 in Camoufox 156), then the metadata's
offset, which is the body's length; the engine reads at most 1 MB of
metadata besides its chunk hashes and checks every read for what it got.
It undoes `gzip`, `deflate` (zlib's format, else raw), `br` and `zstd`
with zlib's streams, off the event loop's hot path, and stops once the
request's `max_body_bytes` came out (the result says the body was cut). It
gives nothing where the body's length is not the kept head's
`Content-Length`, where no entry holds the key, where the body does not
decode, or where the coding is a compression dictionary's (`dcb`, `dcz`,
which this Firefox may use since the launch plan turns dictionaries on):
it would need the dictionary, which this engine does not look up. It only
reads the cache, never writes it, and never through the page.
`cache-entry.test.ts` pins the reader against entries it writes itself and
one file name observed in a Camoufox 156 profile; only the parity suite's
F178 case, which asks a real Camoufox for the kept body (plain and
gzipped), shows that a new build still writes the format this reads. Run
it when Camoufox moves.

## Large bodies and messages

Firefox's driver unpacks a response's body whole, inside the browser's own
process, and takes some thirty times its unpacked size in memory for it
(measured: 100 MB took 2.7 GB). The engine
(`engine-firefox/src/bounded-body.ts`) therefore learns the unpacked size
first and then takes the first of these that applies:

1. Up to 8 MB, or not packed at all: the driver is asked. Never for a body
   with several codings, which it undoes one by one, each whole, nor for one
   of more than 10 MiB as sent, packed or not, of which it keeps nothing
   (F334).
2. In the browser's HTTP cache (`cache2/entries`): the entry is read from
   the disk as a stream, unpacked where it is packed, no further than the
   request's limit. Only the entry of that very answer counts (below).
3. Up to 16 MB: the driver is asked.
4. Otherwise the body is left out, and the log says `a body is left out`,
   with `packed_bytes` and, where it is known, `bytes`. The result has
   `raw_body: null`, named in `missing` (`not_kept`, or `timeout` where it did
   not come within its time), or a script's answer with `bytes: null`. A
   result that lacks its raw body is not put into the response cache.

The driver is asked for 16 MB at one time over all browsers of the sidecar,
and each browser has one body in that line; more waits for its turn, 10 s at
most, and is left out after that. One of up to 256 kB waits for none, only
for a picture or a print of its own page.

The size is the browser's own (`decodedBodySize` of its timing entries),
read in the driver's isolated world, which a page cannot look into. For the
answers of scripts an observer collects them there, only while a request has
`capture.xhr`. A size of 0, or the same as sent, says nothing (another
site's answer without `Timing-Allow-Origin` or CORS, or a coding the browser
did not undo) and counts as unknown. Of a body that was cut, `bytes` is the
least it has where the browser did not tell its size in time.

The engine takes a size only where it is certain which answer it is of: the
browser has to list as many answers of that address and length as the driver
saw end, for the document that asked. The size of a compressed answer is unknown

- where a script asked the address with `OPTIONS` (the driver tells of
  none), or the browser has seen more than 65,536 addresses asked so;
- where a service worker gave it; the driver has no body of one in any case,
  nor is it looked for in the cache;
- where a worker asked for it (the page's list has none of its answers);
- where another request for the same address broke off, went through a
  redirect that led nowhere or was answered `304`, unless the address is of
  the document's own origin (a sandboxed one has none), no request for it was
  redirected, and the browser told of every answer it had;
- where the browser hides the size of any answer of the address, or lists one
  that had none (a request that broke off before its answer, a `204`);
- where it lists more answers of the address than the driver saw end;
- where one address had more than 256 answers in a document, or the document
  more than 4,096 answers or addresses;
- in a document the browser brought back from its history, and in the first
  page of a frame whose empty document had asked for something;
- where the answer ended before the driver told of its page, on any but the
  first page of a tab or frame;
- where the page does not answer in time: 3 s, and 0.5 s where the cache has
  the body.

An address may have an entry of another answer, an older or a newer one. So
an entry is read only
(`engine-firefox/src/answer-log.ts`) where its head has the answer's `Date`,
`ETag`, `Last-Modified`, `Content-Length` and `Content-Encoding`, and

- for an answer of the site: its file was made while the answer was under way,
  or up to a second after it, and no other answer of the address with the same
  head was;
- for one of the browser's cache: its file was there as the request began, and
  the site was not asked for the address since, nor within a second before;
  and where the browser heard the site give an answer with that head, it was
  one only, and this is its file. So the second of two requests made shortly
  after each other has no body where it needs the cache; of two made at once
  neither may have one, since the browser finishes their entry some seconds
  later.

It is looked at again once it was read. Two answers of one address that are
as long as each other, say the same of themselves and were under way at once
cannot be told apart, and neither is read; nor are two such entries, one for
requests with cookies and one for those without (for an answer of the cache,
two as long as each other, whatever they say); nor any entry on a file
system that does not say when a file was made (ext4, XFS, Btrfs and overlay
do). The comparison covers the answers the driver tells the sidecar of.

Where the size came from that list, the browser's own memory is watched
while its driver unpacks the body (`engine-firefox/src/body-guard.ts`),
since the list is no count of the driver's own. Once it takes 1 GB more than as
that body was asked for, and forty times the bytes asked for since (24 MB of
them count at most), that browser is ended, and the log says `a
body takes far more memory than its size`, with `bytes` (what it took) and
`asked_bytes`. The running request fails (`aborted`, so the attempt ends
`provider_error`: no block, nothing booked against the site, and the persona
does not cool), and the next one starts the browser again on the same profile.
A page request with a retry left is tried again by another persona, as after
any such end. A flow ends as any whose browser ended (`browser_ended`): it is
tried again only where it had not yet clicked, typed or done anything else on
a page, and else its result says `flow_acted` (F388); in a session it is not
tried again at all. The next persona on the site
keeps its browser: for a day, or until the sidecar starts again, no size told
on a page of that site is believed, by the host the request named or a flow's
`goto` steps do, and by the one the tab showed. A body that needs such a size
is read from the cache or left out. This holds for every persona that comes to
the site, and for the exact host only.

One such line is a page to look at, not a fault of the host. Honest pages stay
far below: only growth while such a body is being unpacked counts, and with
twelve large WebGL scenes on the page that was 670 MB where 1280 are allowed.
A picture or a print of the page may take over 1 GB, so the two are kept
apart: it waits up to 3 s for such bodies under way, and no other is begun
while it is taken, for up to 30 s. One that takes longer to unpack goes on
beside the picture, and is still watched.

One message from the browser to the sidecar has a limit, 64 MiB
for an event and 192 MiB for the answer to a command
(`engine-core/src/driver-pipe.ts`, shared with Chromium): a browser that
writes a longer one is ended, and the next request starts it again
(`engine-chromium.md` has the log line, and the limit of all browsers'
messages together). The driver lets go of a response's
body once it was read (`engine-core/src/driver-body.ts`, shared too): with a
driver that would not, no context opens (`browser_launch_failed`, "the
driver is not the one Kage knows").

## Camoufox's own calls

As stock Firefox does (`media.gmp-manager.updateEnabled` stays on,
`docs/evidence/camoufox-156-prefs-audit.tsv`), Camoufox's media plugin
manager asks for its plugins 20 to 27 seconds after a browser starts:
`aus5.mozilla.org` (the update check), `ciscobinary.openh264.org`
(OpenH264) and `update.googleapis.com` (Widevine), once per profile. They
leave through the persona's proxy, or from the host's own address under
`egress.mode: direct`; a Firefox persona therefore talks to Google too. A
browser that is closed within 20 seconds, a persona's self-test, asks
nothing. The site the persona reads sees none of it (QA round three,
bgcalls-02).

## Settings

| Variable (compose) | Sidecar variable | Default | Meaning |
|---|---|---|---|
| `KAGE_SIDECAR_TOKEN` | `SIDECAR_TOKEN` or `SIDECAR_TOKEN_FILE` | none, required | The shared secret. |
| `KAGE_SIDECAR_MAX_CONTEXTS` | `SIDECAR_MAX_CONTEXTS` | 3 | Contexts, and browsers, at once. |
| `KAGE_SIDECAR_CONTEXT_IDLE_MS` | `SIDECAR_CONTEXT_IDLE_MS` | 360000 in compose, 120000 elsewhere | An unused context is closed after this. Keep it above Kage's `scheduler.context_idle` (5 minutes). |
| `KAGE_SIDECAR_MAX_PAGES_PER_BROWSER` | `SIDECAR_MAX_PAGES_PER_BROWSER` | 500 | A browser is restarted after this many navigations. |
| `KAGE_SIDECAR_STALL_MS` | `SIDECAR_STALL_MS` | 30000 | How long the sidecar may stop answering before it ends itself, so that compose starts it again (F103; `engine-chromium.md`, "A page that stops the engine"). 0 never. |
| `KAGE_SIDECAR_AUDIO` | `SIDECAR_AUDIO` | `pulse` in the images, `none` elsewhere | The sidecar runs a PulseAudio with one output and one input that go nowhere, so that browsers find devices. Both engines. |
| | `SIDECAR_CAMOUFOX_DIR` | `/opt/camoufox` | Where the pinned build is unpacked. |
| `KAGE_FIREFOX_GENERATOR` | `SIDECAR_FIREFOX_GENERATOR` | `camoufox-js` | The generator of new personas, or `camoufox` for the Windows ones; the sidecar then checks that one's model before it is ready ("The second generator"). kage's `engines.firefox.generator` is set from the same variable. |
| | `SIDECAR_FPGEN_MODEL_DIR` | `/opt/fpgen-model` | Where that generator's model is unpacked. |
| `KAGE_SIDECAR_SELFTEST_PROBE_URL`, `…_ECHO_URL` | the same with `SIDECAR_` | unset | The self-test's own pages. |

On the kage side: `sidecar.firefox_url`, `engines.firefox.browser_major:
156`, and `personas.upgrade_backup_days` (7, how long a profile's copy
from before a browser upgrade is kept). Firefox 156 has an http path on
Kage's own profile `firefox_156` (ADR 0017). This is `firefox_151` with
the fifteen cipher suites and five key exchange groups Firefox 156 offers,
in its order, and Firefox's own `Accept-Language` weights. A Firefox persona's `wreq_profile` is
`firefox_156`, and level 1 is served by Firefox personas.

The container: user 65532, read-only root filesystem, every capability
dropped, `no-new-privileges`, Docker's default seccomp profile, writable
`/tmp`, the personas volume and the sidecars' own files (`sidecar-files`,
below `/var/lib/kage/artifacts/sidecar`; never the stored results), 1 GB of
`/dev/shm`, 45 s to stop (`engine-chromium.md`, "What the container needs";
the lock a killed Firefox leaves in its profile keeps no other out). The
stack smoke test checks it on a running container with a context open
(`tests/e2e/firefox-hardening.mjs`).

**The Firefox image is not published.** The Camoufox build bundles
Microsoft's and Apple's font files (2.1 GB of the 156 build's 2.4); they are what makes the font check
pass, and a public image of ours would redistribute them. Build it where
it runs: `just build-images`. (This is the project's default, not legal
advice; it is one matrix entry in `.github/workflows/release.yaml`.)

## The ua-parser-js override (ADR 0008)

camoufox-js asks for ua-parser-js 2.x, which is AGPL-3.0-or-later. The
workspace overrides it to the MIT 1.0.x line
(`sidecar/pnpm-workspace.yaml`). One function of the launcher behaves
differently with it: `launchOptions` asks whether the parsed system name
starts with `macOS`; the 1.x line says `Mac OS`, so a macOS persona would
be taken for a Linux one (Linux fonts, Linux WebGL). Kage never calls that
function, and the engine never loads the package at all:
`engine-firefox/src/index.test.ts` ("ua-parser-js (ADR 0008)") generates
and plans all three systems and then asserts that the module was never
loaded, and pins the differing answer. **Anyone who calls `launchOptions`
in this tree gets macOS wrong.** Re-run that test and read the launcher's
`utils.js` on every camoufox-js bump.

## Moving to a new Camoufox build

A bump is a dedicated change (`docs/versions.md`, fingerprint-critical).
Kage never uses a launcher's download: the image build and
`scripts/setup-camoufox.sh` fetch the pinned build by URL and checksum,
and the engine refuses any other build.

**Learning of a new build.** Builds are published on the GitHub releases
of `daijro/camoufox` (watch its releases). Since its pull request 810
upstream pre-releases every tested merge and promotes by tag, so the
pre-release flag says nothing about a build: read the pull requests a
build contains instead, for what a page can read (the line's `LEAKS`
list, its changelog). Firefox itself moves every two weeks; a Camoufox
build follows it by weeks, and a persona claims the build's version. No
launcher of camoufox-js accepts the 156 builds, and the engine does not
need one to.

1. Take the version, the release and the SHA-256 of the Linux x86_64 zip
   from the build's GitHub release (GitHub shows the asset's digest):
   `CAMOUFOX_VERSION`, `CAMOUFOX_RELEASE`, `CAMOUFOX_SHA256` in
   `deploy/docker/sidecar.Dockerfile`, and the first two in
   `engine-firefox/src/host.ts` too. `just setup-camoufox` (with
   `KAGE_CAMOUFOX_ARCHIVE=<path>` it keeps the archive for the next run).
   It stops at Kage's changes of the driver (ADR 0021): the tool refuses
   any archive but the one it was written for. Set
   `CAMOUFOX_OMNI_SHA256` in the Dockerfile to the new build's own
   `omni.ja` (`sha256sum /opt/camoufox/omni.ja`), look whether
   `modules/juggler/content/main.js` still forces the focus
   (`overrideHasFocus`, `forceActiveState`) and whether a page has its
   focus back from a window it opened without the statement added to
   `activateAndRun`, whether Ctrl+P still calls
   `PrintUtils.startPrintWindow` with no `windowDotPrintOpenWindowInfo`,
   whether that script can still be read by a page, whether
   `CamoufoxWindow.sys.mjs` still holds a window's size, and whether a page
   still reads the place of a window it opened in the very next line as it
   stays (`window-place.integration.test.ts`), and either adapt
   `scripts/patch-camoufox-juggler.mjs` and set
   `CAMOUFOX_OMNI_PATCHED_SHA256` in the Dockerfile and
   `CAMOUFOX_OMNI_SHA256` in `host.ts` to what it gives, or take out what upstream
   no longer needs. A test keeps the Dockerfile and
   `host.ts` at the same values; the parity cases of F282 say whether a
   page hears another tab or window in front as a stock Firefox does. A
   change of the driver beyond ADR 0021's statements is the owner's.
2. `just test-node`. The pinned-seed test shows what changed in generated
   fingerprints; the parity suite re-checks the coherence bar, the
   captures, the input path, user activation, a moved persona (a document
   of the previous major, moved and opened on a profile the previous
   major left), third-party storage and popups on the new build. Read
   `properties.json` of the new build: keys it declares `removed` are
   left out by themselves, new live keys are the generator's to fill or
   not; `personaFontconfig` and `validateConfig` fail loudly when the
   fontconfig files or the property types no longer fit. Measure whether
   the new build can show the recorded windows ("The window's place"
   above), and whether `TASKBAR_HEIGHT` is still what the browser reports
   (`window-place.integration.test.ts` fails where it is not); taking
   `shownWindow` out moves the windows of stored personas again, so that is
   the owner's decision.
3. **Audit the preferences.** Download Mozilla's Linux build of the same
   Firefox version (`archive.mozilla.org/pub/firefox/releases/<version>/`,
   checked against its `SHA256SUMS`), unpack it, and run, as a user that
   is not root:

   ```bash
   node scripts/audit-camoufox-prefs.mjs --stock <dir>/firefox --out prefs-audit.tsv
   ```

   It starts the stock browser with nothing driving it and a persona of
   Kage's engine, each from a copy of its build with a preference dump,
   and writes every preference that differs twelve seconds after start,
   with where the persona's value comes from and what the last audit
   (`docs/evidence/camoufox-<major>-prefs-audit.tsv`) said about it. Run it
   three times and keep a table two of them agree on: the stock browser
   joins the rollouts it ships with some seconds after its start, and a run
   in which it was late (seen once in twelve runs, seven of a Windows claim and five of a macOS
   one) shows their preferences at
   other values, `network.http.dictionaries.enable` among them.
   `scripts/pref-audit.test.mjs` holds this runbook's figures and its list
   of visible preferences to the committed table. Every
   row marked `new: review` gets a decision: invisible to pages and
   servers (the browser's interface, its background services, what the
   driver needs), or visible, and then either set as in stock in
   `basePreferences` (`launch-plan.ts`) with its reason, or kept and
   listed above under "Preferences a page or a server can see". Commit the
   new table as the evidence of the bump. What a page reads that no
   preference explains is found by comparing a stock browser and a
   persona on the same page, as above (the coherence probe and
   `kage selftest browser` are the start).
4. `just capture-browser-fingerprint firefox`, then "A new browser major"
   in `docs/runbooks/fingerprint-echo.md` (the capture replaces the
   previous major's in `tests/fixtures/fingerprints/browser/`, and
   `BROWSER_ONLY_MAJORS` or `VERIFIED_MAJORS` names the new one).
5. Set `engines.firefox.browser_major` in the deployment, with the image.
6. Run the self-test against your own pages, and the live suite once with
   `KAGE_LIVE_RECORD=1` after reviewing its findings: it judges the run
   against the previous major's baseline and records the new one
   (`tests/fixtures/selftest/firefox-<major>-live.json`), which replaces
   the old.
7. **Move the second generator with it** (ADR 0019): npm `camoufox` at the
   version whose `browser-pin.json` names the new build (a test fails until it
   does), its patch and overrides, `fpgen-js` and the model it names. List again
   what differs between the records' Firefox and the new one, and read
   `official-generator.integration.test.ts` for the screens the new model gives.
8. Update `docs/versions.md` and the changelog.

**The personas move by themselves.** A persona's document names the
build's version; at its first open under a newer major the sidecar moves
it (`POST /v1/personas/upgrade`) and kage stores it, and the engine copies
the profile to `.upgrade/<persona id>` before Firefox moves it forward.
What an operator does around a deploy, and the way back, is in
[upgrading-an-engine.md](upgrading-an-engine.md).

## Fallback: a Python engine behind the same contract (risk R1)

camoufox-js is labeled experimental. If it becomes unusable, the Firefox
engine is replaced by a Python service that uses the upstream `camoufox`
launcher and Playwright for Python. Kage and the Chromium sidecar do not
change: the replacement is a container that speaks the same HTTP contract,
`sidecar/packages/contract/openapi.json` (its `info.version` is the
contract's), on the same port, with the same shared secret.

It must implement exactly these endpoints, with the schemas of that
document validated in both directions and every error as `{code, message}`
with the document's codes:

| Endpoint | What it must do |
|---|---|
| `GET /v1/health` | `engine: "firefox"`, the browser version, contexts in use, `contract_version`. |
| `GET /v1/metrics` | The metrics of spec §20 that start with `sidecar_`. |
| `POST /v1/personas/generate` | A fingerprint document from a 64-hex seed: the same seed and constraints give the same bytes. The document is opaque to Kage; it must hold everything needed to start the same browser again. |
| `POST /v1/personas/upgrade` | The same persona for the browser the engine runs: a document of an older major moved (its browser version and `User-Agent`, nothing of the device), the same bytes for the same request; one of a newer major refused with `browser_major_mismatch`. |
| `POST /v1/contexts` | One browser per persona on its own X display, the persisted fingerprint applied, language, time zone and position from the request (`geoip` off), the proxy with credentials, loopback through the proxy, WebRTC confined, a persistent profile. Idempotent per persona; `context_conflict`, `context_limit`. |
| `DELETE /v1/contexts/{id}` | Close and flush the profile. |
| `POST /v1/contexts/{id}/navigate` | The page result of spec §10.2 with every capture, the `behavior` options and the entry by a link. |
| `POST /v1/contexts/{id}/flow` | The v1 actions of spec §10.5 as NDJSON: one `step` line per finished step, then one `final` line. Before its first `click`, `type`, `press` or `select` sends any input, one `acts` line with a permit; no input until the permit came. |
| `POST /v1/contexts/{id}/flow/permit` | Lets that flow go on, while its context is busy with it; `taken: true` once it was let, however often it is asked; `false` for one that gave up, which sends nothing; `permit_unknown` where the last flow that asked had another. |
| `POST /v1/contexts/{id}/state/export`, `…/import` | Cookies as rows of `http_cookies`, storage of the page's origin. An imported cookie whose expiry is past deletes the browser's. |
| `POST /v1/contexts/{id}/selftest` | The page kinds `probe`, `echo`, `sannysoft`, `creepjs`, `generic`, judged as engine-core judges them. |

What a replacement must keep, because Kage relies on it and tests it:

- Determinism: generation from the seed only, and an open that generates
  nothing.
- Input through the display (XTEST), never through the driver, with the
  persona's keyboard layout; the upstream launcher's `humanize` stays off.
- The fontconfig rule above (the Python launcher sets its own path: check
  that generic families resolve to three different fonts).
- No addon, no download at run time, Firefox's own default for autoplay,
  the persona's UI language at startup, no privacy signal the user did
  not ask for, and the preferences of `basePreferences` (the Python
  launcher starts the same build with the same `camoufox.cfg`).
- Reads that grant no user activation. Playwright for Python drives the
  same Juggler, so the same rule about the build holds: a build that has
  the fix (156 and later). The probe fails hard otherwise
  (`automation.user_activation`).
- The parity suite's expectations. Its tests are TypeScript, but they only
  need an `Engine`; the simplest proof for a Python engine is to run them
  against it through a thin `Engine` that calls its HTTP endpoints.
- The license review of its own dependency tree (the Python launcher's is
  not the one reviewed here).
