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
   for a browser that does not shuffle them); the Akamai string; and the
   typed navigation's headers with their names, order and values. The
   payloads of the other extensions are not compared: the echo records
   their presence and order only.
3. **Firefox 156 now.** `firefox_156` is `firefox_151` with Firefox
   156's fifteen cipher suites and five groups, in the order Camoufox
   156.0.1 sends them. `Accept-Language` is written by the rule of the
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
   (`PersonaManager::load`), with no migration. Otherwise a Firefox 156
   persona generated while 156 was browser-only would keep a null profile
   for life: only an engine upgrade resolves the profile again, and its
   major does not move.

## Consequences

- A Firefox persona of this release has an http path: its `wreq_profile`
  is `firefox_156`, set at generation, at a browser upgrade, or for one
  stored before, at the next start (a log line says so). Level 1 traffic
  is site-visible: a site sees a Firefox 156 `ClientHello` and HTTP/2
  preface from the persona's address, without the page's subresources
  and scripts a browser would load.
- A deployment's Chrome personas stay browser-only, and the alert
  `http_profile_missing` keeps saying so for them.
- The `Accept-Language` Kage writes for the mapped wreq-util profiles
  `firefox_147` to `firefox_151` moves to Firefox's own rule too; no
  engine runs those majors, and the fixtures (header names only) do not
  move.
- The capture format gains `tls`; the Chrome 155 capture, recorded
  before, has none, and a verified major must have it.
- Rejected: git pins on unreleased wreq and btls (an unreviewed
  BoringSSL under every profile, a supply-chain policy change, and still
  no record of Chrome's trust anchor list); waiting for releases for
  both engines (Firefox would have waited for nothing it needs).
