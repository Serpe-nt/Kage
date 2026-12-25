# ADR 0017: Level 1 on profiles Kage builds itself, Firefox first

Status: accepted on 2026-12-21 by the owner. Two decisions of that day:
"Measure our own (Recommended)" (build level-1 profiles from Kage's own
captures of the browsers it ships, and turn level 1 on once they match),
and, when the Chrome half proved impossible on published releases,
"Firefox now, Chrome later (Recommended)".

## Context

Level 1 (`http-emulated`, spec §25) is a persona's http client: its
browser's TLS and HTTP/2 fingerprint and its navigation headers, with no
page behaviour. Spec §6.1 step 4 served a persona only with a wreq-util
profile of the same major, or with the newest one presenting a newer
major once a capture showed that the newest profile alone looked the
same. Kage ships Chrome 155 (the Chromium image) and Camoufox 156 (built
from Firefox 156.0.1); wreq-util 0.2.0 tops out at `chrome_149` and
`firefox_151`, and so does 0.2.1, the newest published. Both majors were
browser-only (`BROWSER_ONLY_MAJORS`), so level 1 was refused
(`level_unavailable`) in every deployment.

The captures against Kage's own echo
(`tests/fixtures/fingerprints/browser/`) say what differs:

- **Firefox 156** against `firefox_151`: two cipher suites fewer
  (`c009`, `c00a`), and two key exchange groups fewer (`ffdhe2048`,
  `ffdhe3072`), which JA4 does not show and a capture of the
  `ClientHello`'s raw lists did (2026-12-21). The extensions and their
  order, the signature algorithms, the key share groups, ALPN, HTTP/2 and
  the header order are equal. One header value differs:
  `accept-language: en-US,en;q=0.9` where Kage wrote `q=0.5`. Firefox
  changed its rule in 147 (Mozilla bug 2000765: `FIREFOX_147_0_RELEASE`
  has it, 146.0.1 does not; `rust_prepare_accept_languages` now lowers
  the weight by 0.1 per language like Chrome).
- **Chrome 155** against `chrome_149`: one more extension (`ca34`,
  trust anchor identifiers) and three more signature algorithms (`0904`
  to `0906`, ML-DSA); `accept` names `image/jxl`.

What the pinned crates can express (wreq 0.16.1, wreq-util 0.2.0, btls
0.5.6), checked on 2026-12-21:

- wreq's `TlsOptions` has public fields, so a profile can be a
  wreq-util profile with its cipher list and its groups replaced. That is
  all Firefox 156 needs.
- The BoringSSL of btls-sys 0.5.6 knows no ML-DSA signature algorithm
  (`SSL_SIGN_*` ends at Ed25519) and refuses any code point it does not
  know (`set_sigalg_prefs`, `SSL_R_INVALID_SIGNATURE_ALGORITHM`); its
  patches add none. It has `SSL_CTX_set1_requested_trust_anchors` in C,
  but neither btls 0.5.6 nor wreq binds or reaches it, and calling
  `btls-sys` directly would need `unsafe` in `kage-http`.
- Nothing published is newer: btls 0.5.6 is the newest release, wreq
  0.16.5 (2026-11-25) still depends on `btls ^0.5.6` and has no
  `trust_anchors`, wreq-util 0.2.1 has neither. Upstream wreq-util's
  unreleased Chrome 150+ profiles get both from git revisions of wreq
  (`b4114057`) and btls (`8879c026`, a newer BoringSSL), which
  `deny.toml` does not allow (`allow-git = []`) and which would move
  every fixture.

## Decision

1. **Kage builds its own profiles.** A profile of Kage's own
   (`OwnProfile` in `crates/kage-http/src/profile.rs`) is a wreq-util
   profile of the same family, its base, with what the capture showed to
   differ changed through wreq's public options, and its identity
   headers written for its own major. It is named like a wreq-util
   profile (`firefox_156`), is stored as a persona's `wreq_profile`, has
   fixtures on the three systems like every mapped profile, and is
   served exactly for its major. A name wreq-util also ships fails a
   test, so a pin that brings one forces a decision.
2. **Verified means equal to the capture in everything recorded.** A
   major is in `VERIFIED_MAJORS` only with its own profile and a capture
   that records the `ClientHello`'s lists in the order sent (`tls`), and
   the fingerprint gate compares that capture with what the http path
   sends: the JA4; the cipher suites, groups, signature algorithms, key
   share groups and ALPN protocols in order (and the extensions in order
   for a browser that does not shuffle them); the bodies of the
   extensions whose content does not change between connections
   (`status_request`, `ec_point_formats`, `extended_master_secret`,
   `compress_certificate`, `record_size_limit`, `delegated_credentials`,
   `supported_versions`, `psk_key_exchange_modes`,
   `renegotiation_info`, with a GREASE version written as `0x0a0a`); the
   key derivation function and the lengths of the key and the payload of
   the GREASE `encrypted_client_hello`; the Akamai string and the priority
   fields of the navigation's `HEADERS` frame; the typed navigation's
   headers with their names, order and values, over HTTP/2 and over
   HTTP/1.1 (names as spelled there). The `ClientHello` is also compared
   on 24 fresh connections, half of them to a second name: what
   BoringSSL draws per connection (the AEAD of the GREASE
   `encrypted_client_hello`) must move nothing else. The AEAD is drawn per connection by Firefox too (AES-128-GCM or
   ChaCha20-Poly1305, 14 and 10 of 24 Camoufox connections), and
   wreq-util's `random_aes_hw_override` does the same.
3. **Firefox 156 now.** `firefox_156` is `firefox_151` with Firefox
   156's fifteen cipher suites and five groups, in the order Camoufox
   156.0.1 sends them, and the weight of its requests' `HEADERS` frames
   (42; `firefox_151` sends 22), which the gate found once it compared
   the priority. `Accept-Language` is written by the rule of the
   profile's major: Firefox before 147 spreads the weights evenly,
   Firefox 147 and later and Chrome lower them by 0.1. A one-off capture
   with four languages confirmed the rule on the shipped Camoufox. Level 1
   is accepted for requests that a Firefox persona may serve.
4. **Chrome 155 later.** It stays in `BROWSER_ONLY_MAJORS`. Level 1 is
   refused with `level_unavailable` when only Chrome personas may serve
   a request (its `persona.engines`, or the site's policy `engines`), and
   `kage config check` says which engines have level 1
   (`http.level_one_engines`, `http.engines.<engine>.level_one`). Kage
   adds its own Chrome 155 profile in a pull request of its own once
   these are published (`CHROME_155_NEEDS`): a btls after 0.5.6 whose
   BoringSSL sends the ML-DSA signature algorithms and binds
   `SSL_set1_requested_trust_anchors`, and a wreq whose `TlsOptions` has
   `trust_anchors`. That pull request also records a richer Chrome 155
   capture with the `ca34` payload (which trust anchor IDs, in which
   order), which the current capture does not hold.
5. **No pin moves.** No git dependency, no `deny.toml` change; wreq,
   wreq-util and btls stay as `docs/versions.md` records them.
6. **Stored personas gain the profile.** A persona stored without a
   profile gets its major's profile when `kage serve` starts
   (`PersonaManager::load`), with no migration, and the event
   `persona_http_profile_gained` records it. Otherwise a Firefox 156
   persona generated while 156 was browser-only would keep a null profile
   for life: only an engine upgrade resolves the profile again, and its
   major does not move. A persona the store cannot update then is loaded
   as it was read, with a warning, and the next start tries again; it
   never keeps the other personas out of the directory.
7. **The persona's name is its profile's major.** The http path refuses a
   persona whose `User-Agent` does not name the major its profile
   presents (`rv:156.0)` and `Firefox/156.0`; `Chrome/155.`), so a
   handshake of one version never goes out under the name of another.
   That major is the one the engine runs: a persona of an older one is
   moved before level 1 is sent (ADR 0024).
   Level 1 that only personas of a major without a profile may serve,
   because it is pinned to a Chrome persona or because every persona of
   the engines and countries it allows is Chrome's, ends with the reason
   `level_unavailable` and is not asked again, where it would otherwise
   wait for nobody and end with `no_persona`. A persona whose major has a
   profile but that lacks the http path for now (one it could not gain
   at the last start) does not make it unavailable: such work waits and
   ends with `no_persona`, as before.

## Consequences

- A Firefox persona of this release has an http path: its `wreq_profile`
  is `firefox_156`, set at generation, at a browser upgrade, or for one
  stored before, at the next start (an event says so). Level 1 traffic
  is site-visible: a site sees a Firefox 156 `ClientHello` and HTTP/2
  preface from the persona's address, without the page's subresources
  and scripts a browser would load.
- A deployment's Chrome personas stay browser-only, and the alert
  `http_profile_missing` keeps saying so for them.
- The `Accept-Language` Kage writes for the mapped wreq-util profiles
  `firefox_147` to `firefox_151` moves to Firefox's own rule too; no
  engine runs those majors, and the fixtures (header names only) do not
  move.
- The capture format gains `tls` (with `extension_bodies` and `ech`) and
  `headers_priority`; the Chrome 155 capture, recorded before, has none,
  and a verified major must have them.
- The length of the GREASE `encrypted_client_hello` payload needed a
  patch to BoringSSL: Firefox sends 240 bytes to most sites, stock
  BoringSSL one of four lengths, and wreq has no option for it
  ([ADR 0022](0022-patched-boringssl-for-firefox-ech.md)).
- Known limit: wreq takes one `HEADERS` priority for each connection, so
  `firefox_156` sends the typed navigation's, weight 42, on each of its
  requests. Those of a page's assets are recorded in
  `tests/fixtures/http-assets/firefox-156.json` and not compared.
- Not compared, as a known limit: a resumed `ClientHello`
  (`pre_shared_key`, `early_data`). The capture opens one connection per
  name and the echo never ends one, so neither Camoufox nor the http
  path is seen resuming. Measured since (2026-12-23): the http path
  does resume. With a TLS 1.3 session its extensions are Firefox's, in its
  order, and the GREASE `encrypted_client_hello` has Firefox's length since
  F299 ([ADR 0022](0022-patched-boringssl-for-firefox-ech.md),
  "Correction"); a test of the gate holds both.
- Level 1 resumes sessions of TLS 1.3 only, and only while they are valid
  (2026-12-23). Firefox always sends `session_ticket` or, when it resumes
  with TLS 1.3, `pre_shared_key` in its place. wreq leaves the first out as
  soon as its session cache returns a session, and BoringSSL adds the second
  for a valid session of TLS 1.3 only. Kage's own cache
  (`TimedSessionCache`) therefore gives wreq no other session, so that every
  other connection sends the hello of a first visit; a test of the gate holds
  it. The cost: a site with TLS 1.2 never sees level 1 resume. Whether a
  Chrome profile, for which wreq keeps `session_ticket`, resumes there is to
  be decided with that profile.
- Level 1 takes two stored sessions for each connection, as Firefox does
  behind an HTTP proxy, where every persona's browser is (2026-12-24).
  Firefox takes one when it opens the socket to the proxy, does not use it,
  and takes another when the handshake begins. A session is taken once only,
  so the site's number of tickets decides which connections resume: with one
  ticket a connection, none of those opened one after another does.
  `TimedSessionCache` does the same at the same two moments, also when
  several connections open at once, and keeps ten sessions per host, as
  Firefox does (`network.ssl_tokens_cache_records_per_entry`). A test of the
  gate holds it. The cost: a connection that does not resume needs the full
  handshake. Only the Firefox profiles do this; a Chrome profile takes one.
- Rejected: git pins on unreleased wreq and btls (an unreviewed
  BoringSSL under every profile, a supply-chain policy change, and still
  no record of Chrome's trust anchor list); waiting for releases for
  both engines (Firefox would have waited for nothing it needs).
