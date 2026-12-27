# Runbook: the fingerprint echo and the http self-test

How Kage checks that its http path looks like the browser it claims to be,
how to run the echo that check needs, and what to do when a fingerprint
moves or a new browser major arrives. Spec §9 and §7.4 are the contract;
this page is the practice.

## What is compared

One typed navigation is sent to an echo, a server that answers with what the
request looked like on the wire. Five things are compared with the values
recorded for the profile:

| Check | What it is |
|---|---|
| `http_version` | The request arrived over HTTP/2. |
| `ja4` | The JA4 of the TLS ClientHello: versions, ciphers, extensions, ALPN, whether a server name was sent. |
| `akamai` | The HTTP/2 fingerprint: SETTINGS, the connection window update, priority frames, the order of the pseudo-headers. |
| `header_order` | The names of the request headers in the order they were sent. |
| `user_agent` | The `User-Agent` that arrived is the one the client meant to send. |

The recorded values are files, one per profile and claimed OS, in
`tests/fixtures/fingerprints/` (`chrome_149-windows.json` and so on). They
are compiled into the binary, so a deployed `kage` compares with the values
of its own build.

## Where the check runs

| Where | When | Echo | Network |
|---|---|---|---|
| `just ci` (`crates/kage-http/tests/fingerprints.rs`) | every change | the in-repo echo, in the test process | loopback only |
| `kage selftest http` | when an operator asks | the operator's own, else a third party | one request through one proxy |
| `tests/live/http-selftest.sh` (`just test-live`) | the gated live suite | the same choice | one request through each of two proxies; one that opens no tunnel is passed over for another |

The server never contacts a third-party echo on a timer. The scheduled
check of each persona (spec §7.4, every 24 h) runs only against the
operator's own echo, when `selftest.http.echo_url` is set.

The CI gate is what makes a version bump safe: a change of the wreq or
wreq-util pin, or of Kage's header tables, that moves any of the five
values fails on that change, with no network involved.

## `kage selftest http`

```bash
kage selftest http --proxy <proxy id> --profile chrome_149
kage selftest http --proxy <proxy id> --profile firefox_151 --platform macos --json
```

| Flag | Meaning |
|---|---|
| `--proxy` | The proxy to leave through (`kage proxy list` shows the ids). A retired proxy is refused. |
| `--profile` | The emulation profile. `chrome_149`, `firefox_151` or `firefox_156`: `kage config check` names what this build serves under `http.exact_profiles` and `http.own_profiles`. |
| `--platform` | The OS the profile claims: `windows` (default), `macos` or `linux`. Not with `--persona`, which has its own. |
| `--persona` | Run as this persona instead of `--proxy` and `--profile`: its profile, its identity, its proxy. The run is recorded for the persona. |
| `--echo` | Ask this echo instead of the configured one. `https` only. |
| `--json` | One JSON document instead of a table. |

The echo that is asked is, in this order: `--echo`, `selftest.http.echo_url`,
`selftest.http.third_party_url` (default `https://tls.peet.ws/api/all`). The
first line of the output says which one and why.

**A third-party echo sees the exit address of the proxy that asks**, next to
a fingerprint that is Kage's. Ask it for a spot check, not for the pool. The
live suite asks it for two proxies per run and moves through the pool by
date for the same reason.

The command uses a fresh client: a new connection and no cookies, because a
resumed TLS session or a `Cookie` header changes what the echo sees. It
exits non-zero when a value differs, writes an audit event `selftest.http`
either way, and raises the alert `http_selftest_failed` (stored as a health
event for the proxy) on a difference. The last lines show where the time
went (tunnel, handshake, first byte, total) and the address the echo saw.

A Firefox profile with `--platform linux` is refused: the profile's own
`User-Agent` names a Linux distribution, and only a persona supplies the
exact one (`kage selftest http --persona`).

### When it fails

| Differs | Likely cause | Do |
|---|---|---|
| `ja4`, with `i` where the recorded value has `d` (`t13i...`) | The echo was addressed by IP, so no server name was sent. | Address the echo by a DNS name. |
| `ja4`, `header_order` or `user_agent`, through one proxy only | Something on that proxy's path terminates TLS itself and sends its own request. | Treat the proxy as unsafe on both paths and replace it (`kage proxy replace`). |
| `ja4` or `akamai`, through every proxy | The wreq or wreq-util build is not the one the fixtures were recorded with. | Check `docs/versions.md` against `Cargo.lock`. A deliberate bump re-records the fixtures (below) in the same change. |
| `header_order`, through every proxy | Kage's header tables are not the ones the fixtures were recorded with. | Compare with the fixture; a deliberate change re-records it. |
| `http_version` | The echo, or something in front of it, offered HTTP/1.1 only. | Do not use an `h1.` host name for the self-test; check what fronts the echo. |

Until the difference is explained, do not send that profile to targets over
http. A persona whose own self-test fails goes into `cooling` (spec §6.3).

"The self-test could not be judged" means there was no answer to compare:
the echo was unreachable, answered with an error, or is not an echo Kage
understands (its own format and the format of tls.peet.ws are understood).

## Running the echo

The echo is part of the `kage` binary. It needs no database and none of
Kage's secrets, only a certificate and its key:

```bash
kage echo serve --bind 0.0.0.0:8443 --cert cert.pem --key key.pem
```

`KAGE_ECHO_BIND`, `KAGE_ECHO_CERT` and `KAGE_ECHO_KEY` set the same three
values. In the compose stack it is the service `echo`, off unless its
profile is on:

```bash
docker compose --file deploy/compose.yaml --profile echo up --detach --wait echo
```

It is healthy once it has read its certificate and key and takes
connections (`kage echo healthcheck`). Where it does not become so, its log
says why.

`KAGE_ECHO_TLS_DIR` in `deploy/.env` names the directory with `cert.pem` and
`key.pem` (default `deploy/echo-tls`); `KAGE_ECHO_PUBLISH_ADDR` and
`KAGE_ECHO_PUBLISH_PORT` say where it is published. Then:

```yaml
selftest:
  http:
    echo_url: https://echo.example.org:8443/
```

What a deployment needs for the result to mean something:

- **A DNS name.** A browser sends the server name in its handshake, and JA4
  records whether one was sent. An echo addressed by IP gives every client
  a different JA4 from the recorded one.
- **A certificate the client trusts.** A public one (ACME) is the simple
  choice and the only one that also works for the captures of the real
  browsers without touching the browsers' trust stores. For the http path
  alone a private authority works too: name its certificate in
  `selftest.http.echo_ca_file` and the self-test client trusts it in
  addition to the public roots. `kage config check` and the start of
  `kage serve` refuse a file they cannot read as PEM.
- **The key readable by the container's user**, uid 65532, and nobody else.
- **Reachable from the proxies' exits**, which means from the internet: the
  echo is the one service besides `kage` that publishes a port. It may run
  on the same host as Kage, because only the proxies' exits ever connect to
  it; the host's own address never does under `egress.mode: proxies`
  (under `direct` the host's personas reach it from there). It has no
  authentication and needs
  none: it tells a caller only what that caller sent. It accepts at most
  256 connections at once and reads at most 1 MB of request body.

`tests/e2e/echo.sh` runs this deployment: the compose profile with a
certificate of a private authority, and `kage selftest browser` for both
engines through a proxy, against pages of its own compose network only. It
writes the authority into the stand-in's browser profile, which has no
other use; a deployment uses a public certificate.

The echo answers every path and method with one JSON document:

| Field | Content |
|---|---|
| `echo`, `version` | `kage-echo` and the format version, so its answers can be told from another service's. |
| `peer` | The address the connection came from: a proxy's exit. |
| `method`, `path`, `http_version` | The request. |
| `tls` | `ja4`, `ja4_r` (the lists written out), the offered version, server name, ALPN, ciphers, extensions, groups and signature algorithms. |
| `http2` | `akamai`, the SETTINGS, the window update, priority frames, the pseudo-header order, and every header of the HEADERS frame in wire order. |
| `http1` | For an HTTP/1.1 request instead: the request line and the header lines exactly as sent. |

The same echo serves the pool's health probes: name it in
`proxies.health.echo_url` (and `proxies.health.host_ip_url`, which the host
reads directly) and the probes read `peer` from it instead of a public
echo, so no third party sees the pool's addresses
([proxies.md](proxies.md#the-echo-and-who-sees-the-pool)). A declared list
needs this most: without it every probe reads `checkip.amazonaws.com`.

A host name that starts with `h1.` is offered HTTP/1.1 only. That is how
the HTTP/1.1 header tables are exercised against a client that prefers
HTTP/2; give the name its own DNS record and include it in the certificate
when you want that outside the tests.

## Recording the fixtures

The fixtures change only on purpose: with a bump of wreq or wreq-util, with
a new profile, or with a change of the header tables that a browser capture
justifies.

```bash
just patched-crates    # http2 and the BoringSSL tree every build needs (ADR 0022)
KAGE_RECORD_FINGERPRINTS=1 cargo test -p kage-http --test fingerprints
```

writes one file per mapped profile and OS from what the in-repo echo
observed. Review the diff like any other change: every line that moved is a
change of what target sites see. Then run the tests again without the
variable; the build embeds the new files and the gate compares against
them.

The values recorded at M3 (wreq 0.16.1, wreq-util 0.2.0) equal the values
published for the real browsers: Chrome sends JA4
`t13d1516h2_8daaf6152771_d8a2da3f94cd`, Firefox
`t13d1717h2_5b57614c22b0_3cbfd9057e0d`.

## A new browser major

`kage config check` shows the state under `http`: the profiles served
exactly (`exact_profiles`, the newest major per browser family that
wreq-util ships), Kage's own profiles (`own_profiles`), the majors verified
beyond wreq-util's (`verified_majors`), the majors the engines bundle with
each one's profile and whether it has level 1 (`engines`), and the engines
that have level 1 (`level_one_engines`).

`engines.chromium.browser_major` and `engines.firefox.browser_major` name
the browser each engine image bundles. The Chromium image of this release
bundles Chrome 155: set `engines.chromium.browser_major: 155`. The Firefox
image bundles Camoufox 156.0.1-beta.39, which is built from Firefox
156.0.1: set `engines.firefox.browser_major: 156`. A set major must be served by a
profile, verified (`VERIFIED_MAJORS`), or recorded as browser-only
(`BROWSER_ONLY_MAJORS`); anything else fails `kage config check`, the start
of `kage serve` and the profile test. That is the gate working: a persona of that engine would
otherwise present one browser version in the browser and another over http.
Both majors of this release are accepted: Firefox 156 is verified on
Kage's own profile `firefox_156`, so Firefox personas use the http path,
and Chrome 155 is browser-only (both below).

### Capturing the real browser

```bash
just capture-browser-fingerprint            # the Chromium engine: Chrome
just capture-browser-fingerprint firefox    # the Firefox engine: Camoufox
```

starts `kage echo serve` on loopback with a throwaway certificate
authority, opens a context of the named engine itself through a local
proxy, and lets that engine's real browser ask the echo: a typed navigation
to `/browser` (a small page of the echo whose script makes the next ones), a
`fetch()` GET, a `fetch()` POST with a JSON body and one without a body, an
`XMLHttpRequest` GET and a POST without a body, a navigation over HTTP/1.1,
one by a link, and the POST of a form with one field and of a form with none.
The POSTs without a body and the forms are recorded over HTTP/1.1 as well
(`_http1`). It writes
`tests/fixtures/fingerprints/browser/<engine>-<major>.json`: the JA4 with
its written-out lists, the `ClientHello`'s lists in the order sent
(`tls`: cipher suites, extensions, groups, signature algorithms, key share
groups and ALPN protocols, GREASE left out), the HTTP/2 fingerprint, and
every request with its headers in wire order. `os` in the file is the system the capturing persona
claimed: `linux` for Chrome, which claims the system it runs on, and
`windows` for Camoufox, which does not claim Linux by default. No network
beyond loopback is involved. The capture is compiled into `kage`
(`kage config check` counts the captures under `http.browser_captures` and
names the browser-only majors) and is what an `echo` page of the browser
self-test is compared with.

### Deciding what the major may do

A major beyond wreq-util's profiles is served only by a profile Kage
builds itself (ADR 0017): `OwnProfile` in `crates/kage-http/src/profile.rs`,
a wreq-util profile of the same family (its base) with what the capture
showed to differ changed through wreq's public `TlsOptions`, and its
`User-Agent` (and, for Chrome, `sec-ch-ua`) written for the real major.

1. Compare the capture with the newest profile of that family.
   `crates/kage-http/tests/fingerprints.rs`
   (`every_browser_capture_is_accounted_for`) does this for every capture
   in the repository, with the profile claiming the system the capture
   claims. It names what differs: `ja4`, `akamai`, `header_order`,
   `header_values`, and `tls_order` for any of the `ClientHello`'s lists
   in order. The extensions count only for Firefox, since Chrome shuffles
   them.
2. Each difference that wreq's options can express goes into an
   `OwnProfile` entry in `OWN_PROFILES`: a cipher list, a groups list, a
   header value rule (`crates/kage-http/src/headers.rs`). Then add
   `(engine, major)` to `VERIFIED_MAJORS`, record the profile's fixtures
   (`KAGE_RECORD_FINGERPRINTS=1`, "Recording the fixtures" above), and run
   the test. A verified major's capture must hold `tls`, and the test
   compares the capture with what the profile sends in all of the above.
   Every value must be equal.
3. A difference that the pinned stack cannot send (a TLS extension or a
   signature algorithm its BoringSSL does not know) makes the major
   browser-only. Add it to `BROWSER_ONLY_MAJORS` with the reason and the
   releases that would change it, and to the test's list of what differs.
   Personas of that engine have no `wreq_profile` until a profile is
   verified for it. Bumping wreq, wreq-util or btls is a
   fingerprint-critical change of its own (`docs/versions.md`).

A persona stored without a profile gains its major's profile at the next
start of `kage serve` once a build verifies one. No upgrade or migration is
needed.

### Moving btls-sys, btls or wreq: the BoringSSL patch

Kage builds BoringSSL with a patch of its own (ADR 0022). When a bump
moves btls-sys:

1. Read `ensure_patches_applied` in the new crate's `build/main.rs`. The
   patches it applies with its default features, in their order, must be
   `UPSTREAM_PATCHES` in `scripts/boringssl-source.sh`.
2. Run `scripts/boringssl-source.sh`. If Kage's patch no longer applies,
   it fails: rebase `patches/boringssl/ech-grease-firefox.patch` on the
   new `ssl/encrypted_client_hello.cc`, `ssl/extensions.cc` and
   `ssl/internal.h`. If wreq has gained an option for the length of the
   GREASE ECH payload that computes it as Firefox does, use that and drop
   the patch.
3. Put the path `scripts/boringssl-source.sh --path` prints into
   `.cargo/config.toml` (any change to the script or a patch moves it),
   and the version, the tarball's and the patch's sha256 into
   `docs/versions.md`. Check that the variables btls-sys reads
   (`build/config.rs`) are those `crates/kage-http/build/boringssl.rs`
   refuses.
4. Run `just deny` and the fingerprint gate. `firefox_156` must send 240
   on every fresh connection to the echo's names and Firefox's length with
   a session and for longer names and addresses
   (`the_ech_payload_has_firefoxs_length_with_a_session_and_for_every_host`),
   `chrome_149` must still vary, and
   `only_firefox_profiles_send_ech_grease_without_grease` must hold.

### Moving http2 or wreq: the http2 patch

Kage builds http2 with a patch as well (ADR 0022, amendment). When a bump
moves http2:

1. Run `scripts/http2-source.sh`. If the patch no longer applies, it fails:
   rebase `patches/http2/request-priority.patch` on `send_request` in the new
   `src/proto/streams/streams.rs`. If wreq has gained a priority per request,
   use that and drop the patch.
2. Check that wreq-proto still hands a request's extensions on to http2 in
   `src/proto/http2/client.rs`.
3. Put the path `scripts/http2-source.sh --path` prints into
   `.cargo/config.toml`, and the version and both sha256 into
   `docs/versions.md`.
4. Run `just deny`, `just test-scripts` and the fingerprint gate
   (`a_request_carries_the_priority_of_its_kind`), and the test of the
   frames themselves (`cargo test -p kage-http --test frames`). Its Chrome
   fixture is recorded again only where a profile changed on purpose.

### When the Firefox major moves

Check the length of the GREASE ECH payload again, too. The patch holds
one number that depends on Firefox's `ClientHello`: 108, for 15 cipher
suites and 10 extensions that TLS 1.3 keeps (ADR 0022). A cipher suite more
is 2 bytes, an extension more is 2. The test above computes the length from
the hello itself and fails when the two disagree. NSS can change the rule as
well: read `tls13_MaybeGreaseEch` in its `lib/ssl/tls13ech.c`, and measure a
name of 107 and one of 108 bytes and a resumed session on the new build.

### Chrome 155: browser-only

Recorded 2026-10-09 from Chrome 155.0.8059.39 on Linux
(`tests/fixtures/fingerprints/browser/chromium-155.json`), compared with
`chrome_149`, the newest Chrome profile of wreq-util 0.2.0:

| | Chrome 155 (real) | `chrome_149` (wreq-util) |
|---|---|---|
| JA4 | `t13d1517h2_8daaf6152771_cb7bf5808d99` | `t13d1516h2_8daaf6152771_d8a2da3f94cd` |
| HTTP/2 | `1:65536;2:0;4:6291456;6:262144\|15663105\|0\|m,a,s,p` | the same |
| navigation header names and order | 13 names | the same 13, same order |

The ciphers are the same; the extensions and the signature algorithms are
not. Chrome 155 sends one extension more (`ca34`) and three signature
algorithms more, the ML-DSA ones (`0904`, `0905`, `0906`), ahead of the
classical list. No header table can make an older TLS stack send those, so
155 is in `BROWSER_ONLY_MAJORS` and a Chrome 155 persona has no http path.
The pinned btls 0.5.6 knows no ML-DSA signature algorithm and refuses a
code point it does not know, and neither it nor wreq 0.16.1 binds
`SSL_set1_requested_trust_anchors`, the call behind `ca34`. Nothing newer
is published (checked 2026-12-21: btls 0.5.6, wreq 0.16.5 on `btls ^0.5.6`,
wreq-util 0.2.1). Kage builds its own Chrome 155 profile once a btls after
0.5.6 sends the ML-DSA algorithms and binds the trust anchors call, and a
wreq has `TlsOptions::trust_anchors` (`CHROME_155_NEEDS`, ADR 0017). That
work records a richer capture first: which trust anchor IDs `ca34`
carries, and in which order, which this capture does not hold. One header
value differs as well: the navigation `Accept` now names `image/jxl`.

The capture also holds the header sets of `fetch()` and `XMLHttpRequest` as
the real browser sends them, which the http path's request kinds follow
(F6). The forms and the POSTs without a body were added to this capture and to
Firefox 156's on 2026-12-26, from the same builds (F663). Level 1 sends a
form's `POST` in the order captured here (F667), as it does a `fetch()`: the
capture is of Chrome 155, while the Chrome profiles of level 1 end at 149, and
there is none of Kage's own of an older one.

### Firefox 156: verified, on Kage's own profile

Recorded from Camoufox 156.0.1-beta.39, which is built from Firefox
156.0.1, claiming Windows
(`tests/fixtures/fingerprints/browser/firefox-156.json`; first 2026-10-18,
again 2026-12-21 with the `ClientHello`'s lists). Compared with
`firefox_151`, the newest Firefox profile of wreq-util 0.2.0, and with
`firefox_156`, the profile Kage builds from it:

| | Firefox 156 (real, and Camoufox 156.0.1) | `firefox_151` (wreq-util) | `firefox_156` (Kage) |
|---|---|---|---|
| JA4 | `t13d1517h2_8daaf6152771_3cbfd9057e0d` | `t13d1717h2_5b57614c22b0_3cbfd9057e0d` | as the browser |
| cipher suites, in order | 15: `1301,1303,1302,c02b,c02f,cca9,cca8,c02c,c030,c013,c014,009c,009d,002f,0035` | 17: the same with `c00a,c009` after `c030` | as the browser |
| groups, in order | `11ec,001d,0017,0018,0019` | the same and `0100,0101` (ffdhe2048, ffdhe3072) | as the browser |
| extensions, signature algorithms, key share groups (`11ec,001d,0017`), ALPN | | the same as the browser | as the browser |
| HTTP/2 | `1:65536;2:0;4:131072;5:16384\|12517377\|0\|m,p,a,s` | the same | the same |
| navigation headers | 11 names | the same 11, same order | names, order and values as the browser |

Two cipher suites are gone from Firefox's list, `c009` since 152 and
`c00a` since 156 (`TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA` and
`…_256_CBC_SHA`). The two finite field groups are gone too, which JA4 does
not show. Both are lists that wreq's `TlsOptions` sets, so `firefox_156`
is `firefox_151` with the browser's cipher list (`FIREFOX_156_CIPHERS`) and
groups (`FIREFOX_156_GROUPS`). 156 is in `VERIFIED_MAJORS`, and a Firefox
156 persona's `wreq_profile` is `firefox_156`.

The TLS is Firefox 156's own, not something Camoufox changes, as far as
JA4 shows it. A stock Mozilla Firefox 156.0.1, measured against the same
echo, showed the same JA4, the same HTTP/2 fingerprint and the same header
order as the Camoufox build. The groups and the other raw lists were
recorded from Camoufox only. The http path matches the browser that Kage's
Firefox personas run. M5's capture of Firefox 152
(`t13d1617h2_86a278354501_3cbfd9057e0d`) was removed with the 152 build.

One header value differed until 2.2: `accept-language`. For `en-US, en`
both the stock Firefox and the Camoufox build send `en-US,en;q=0.9`.
Firefox 147 and later weight languages the way Chrome does (Mozilla bug
2000765, in `FIREFOX_147_0_RELEASE`, not in 146.0.1). The http path now
writes them by the rule of the profile's major (`accept_language` in
`crates/kage-http/src/headers.rs`). A one-off run of the capture with
`de-DE, de, en-US, en` (2026-12-21, not committed) recorded
`de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7` from Camoufox 156, which is what the
http path writes for `firefox_156`. The tests pin both values.

What the gate does not compare: the payloads of the other extensions
(the key shares' keys, the compression algorithms of `001b`, the limit in
`001c`, the delegated credentials' algorithms in `0022`, the ECH
configuration). The echo records their presence and order only.

To record the capture again, for example when the pinned Camoufox moves:

```bash
just capture-browser-fingerprint firefox
```

The capture claims Windows because the Firefox engine does not claim Linux
by default (`engine-firefox.md`). The profile is compared on that system;
the fixtures of `firefox_156` cover all three.

Like the Chrome capture it holds the header sets of `fetch()` and
`XMLHttpRequest` for F6.
