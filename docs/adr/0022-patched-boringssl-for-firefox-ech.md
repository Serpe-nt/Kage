# ADR 0022: Kage builds BoringSSL with one patch of its own, for Firefox's ECH GREASE

Status: accepted on 2026-12-21 by the owner: "Patch the TLS library
in-repo"; the length is computed since the owner's decision of 2026-12-23
(F299). It amends [ADR 0007](0007-wreq-stable-line-exact-pins.md) for
one crate, `btls-sys`, and closes the known difference
[ADR 0017](0017-level-one-on-kages-own-profiles.md) had recorded.

## Context

A browser without an ECH configuration for a site sends a GREASE
`encrypted_client_hello` (`fe0d`): random bytes in the shape of a real
one. Measured against Kage's echo on loopback, 2026-12-21:

| | connections | payload length |
|---|---|---|
| Camoufox 156.0.1 (NSS) | 24, to two names | 240 on every one |
| `firefox_156` on stock btls-sys 0.5.6 (BoringSSL) | 30 | 144, 176, 208 and 240 (7, 6, 11 and 6) |

The key derivation function (HKDF-SHA256), the key's length (32) and the
random choice of the AEAD are the same on both. BoringSSL draws the
length per connection in `setup_ech_grease`
(`ssl/encrypted_client_hello.cc`):
`32 * random_size(4, 7) + aead_overhead(aead)`. That is right for Chrome,
which is BoringSSL, and wrong for Firefox: about three connections in
four carried a length Firefox was never seen to send, and different
lengths from one client show it as well. No option of BoringSSL, btls
0.5.6 or wreq 0.16.1 sets it.

### Correction, 2026-12-23 (F299)

240 is not Firefox's length on every connection. The 24 above were all
fresh ones to two short names. NSS computes the length from the
`ClientHello` it would encrypt (`tls13_MaybeGreaseEch` in
`lib/ssl/tls13ech.c`, read at the tag `FIREFOX_156_0_1_RELEASE`). For the
`ClientHello` of Firefox 156:

- for a host name: `117 + max(100, name) + session`
- for an address: `208 - address + session`

rounded up to a multiple of 32, plus the 16 bytes of the AEAD's tag. `name`
is the length of the host name, `address` that of the address as text
without brackets, and `session` that of the whole `pre_shared_key`
extension with its 4-byte header, 0 without one. 117 is 108 and the 9 bytes
that `server_name` adds to a name. 108 holds the parts that are the same on
every connection: 41 bytes and 2 for each of 15 cipher suites, 5 for the
inner `encrypted_client_hello`, 7 for `supported_versions`, 5 for the list
of the other extensions and 2 for each of the 10 in it. The four that TLS
1.3 does not know (`extended_master_secret`, `renegotiation_info`,
`ec_point_formats`, `session_ticket`) are not counted.

Measured on the pinned Camoufox 156.0.1-beta.39 on loopback, every one of
267 connections, 116 of them resumed, fits; 52 of them were to Kage's own
echo. (In 7 the length of `pre_shared_key` was not recorded and is worked
out from the hello's size.) The borders were measured to the
byte: names of 107 and 108 bytes without a session, 108 and 109 with an
extension of 95 bytes, addresses of 15 and 16 characters.

| Case | Firefox 156 |
|---|---|
| Host name of 11 to 107 bytes | 240 |
| Host name of 108 to 139, 140 to 165, 200, 240 bytes | 272, 304, 336, 400 |
| Address of 3 to 15 characters (every IPv4 address) | 240 |
| Address of 16 to 39 characters | 208 |
| Session resumed, host name of 20 bytes, extension of 79 to 303 bytes | 336 to 560, more for a longer ticket |
| Session resumed, address of 3 to 28 characters, extension of 79 bytes | 304 |
| Session resumed, address of 3 to 15 characters, extension of 271 bytes | 496 |
| Session resumed, address of 39 characters, extension of 79 and 271 bytes | 272, 464 |
| A TLS 1.2 session offered, by ticket or by id | as without one |
| Second hello after a `HelloRetryRequest`, with and without a session | the first one's |
| HTTP/1.1 only, no ML-KEM or no P-256 share | as with them |

Not measured:

- `early_data` adds 2 bytes (read in the source).
- An IPv6 address that holds an IPv4 one (`::ffff:…`). The patch counts its
  text with the IPv4 part in dots, and a URL has it in hex, which is a few
  characters shorter.
- A ticket of about 30 kilobytes or more. It counts twice in the hello,
  whose extensions have at most 65535 bytes, so that resuming with one
  fails.

The patch as first decided wrote 240 on every connection. The http path does
resume (how often is in [ADR 0017](0017-level-one-on-kages-own-profiles.md)),
so the difference showed on ordinary sites that issue tickets, not only on long
names. On 2026-12-23 the owner decided to correct it in Kage's own patch, in
a pull request of its own; the decision below is as amended.

## Decision

1. **One patch.** `patches/boringssl/ech-grease-firefox.patch` gives the
   payload the length above on every connection of a context whose GREASE
   (RFC 8701) is off, and keeps the random length of one whose GREASE is
   on. The session's part is what BoringSSL's own function for the length
   of `pre_shared_key` returns, which the patch makes visible to the code
   that writes the GREASE. BoringSSL is given no name for an address, so
   its text is written from the address the certificate is checked
   against (`inet_ntop`, so the tree builds on POSIX systems only). After a `HelloRetryRequest` BoringSSL sends the first hello's
   extension again, as NSS does. Nothing else of BoringSSL changes.
2. **The coupling to GREASE, and why.** An option of its own would need
   the setter bound in btls and exposed in wreq, three patched crates
   instead of none. "ECH GREASE on, GREASE off" describes NSS: Firefox
   sends the first and never the second, and Chrome sends both. Among wreq-util 0.2.0's profiles it holds for 18, all of them
   Firefox's: Chrome, Opera and Safari turn GREASE on, and `OkHttp` sends
   no ECH GREASE. `random_aes_hw_override`, which only Firefox's profiles
   set too, cannot carry it: wreq turns it into a plain AES override per
   connection, which Chrome's profiles set as well. A test lists the
   profiles the patch pads and requires exactly those 18
   (`only_firefox_profiles_send_ech_grease_without_grease`): a wreq-util
   in which another browser's profile sends ECH GREASE without GREASE
   fails it, and this decision is taken again.
3. **Derived at build time, not vendored.** The crate is 30 MB unpacked
   (5.2 MB packed), nearly all of it BoringSSL. `btls-sys` can build a
   tree given from outside (`BORING_BSSL_SOURCE_PATH`,
   `BORING_BSSL_ASSUME_PATCHED`), so `scripts/boringssl-source.sh` derives
   one: the crates.io tarball of the version `Cargo.lock` pins, checked
   against the lockfile's sha256; the four patches btls-sys applies
   itself, in its order; then Kage's. `Cargo.lock` and `deny.toml` do not
   change, and there is no `[patch.crates-io]`, fork or git dependency.
4. **Fails closed.** `.cargo/config.toml` names the tree for every cargo
   command. Without it btls-sys has no source and its build fails.
   btls-sys looks at the variable only, not at the files, so the tree's
   directory is named after the hash of the script and Kage's patches: a
   change to either is a changed path and a rebuild. The build script of
   `kage-http` refuses a tree that is missing, was derived from another
   btls-sys, script or patches, or that btls-sys would patch again, and
   every variable that would make btls-sys take another BoringSSL (a
   prebuilt library, or a name it reads before this one). Every recipe that
   compiles Rust derives the tree first, as does the image build, and
   `scripts/patched-crates.test.mjs` holds them to it. `just deny`
   derives it afresh and compares it, file by file, with a tree already
   derived in that checkout.
5. **The gate holds it.** The fingerprint gate requires the capture's
   payload length, 240, of `firefox_156` on 24 fresh connections, and
   that `chrome_149` still varies among BoringSSL's four. The rule is
   written out a second time in the gate, from the source, and checked
   against the measured lengths; `firefox_156` must send what it gives on a
   first and on a resumed connection, for names and addresses on both sides
   of the borders. The echo reports the length of `pre_shared_key` for it. A capture is
   compared by the exact length only for a Firefox profile; for a browser
   that draws the length, the captured and the sent one must both be among
   the four.

### Amendment, 2026-12-25 (F493): http2, for the weight of a request

Status of the amendment: accepted by the owner on 2026-12-25 ("Yes it may",
asked whether Kage may carry its own small change to the `http2` library).
The pinned browser's own value is the more human one.

http2 0.5.20 writes one priority into the `HEADERS` frame of every request
of a connection. Firefox 156 gives a request the weight of what it asks for
(`tests/fixtures/http-assets/firefox-156.json`, on no stream and not
exclusive in every case):

| Request | Weight |
|---|---|
| Navigation; stylesheet with `fetchpriority="high"`; preload of a stylesheet, a script or a module | 42 |
| Script with `fetchpriority="high"` | 32 |
| Other stylesheets and scripts, the icon, `fetch()`, `XMLHttpRequest` | 22 |
| Script with `fetchpriority="low"` | 12 |

`patches/http2/request-priority.patch` lets a request carry its own priority
in its extensions and leaves one that carries none as it was. wreq and
wreq-proto hand the extensions on already, so that http2 is the only crate
patched. Only `firefox_156` attaches one (`Identity::weight`); Chrome's
profiles and those of wreq-util never do, and a test compares the frames
Chrome's profile writes for a navigation and a `fetch()`, byte for byte, with
those recorded from the published http2 (`tests/fixtures/http2-frames/`). A
preflight has 22, as its request has: recorded for `fetch()` and
`XMLHttpRequest`, on a first and on a second visit. Not recorded, and taken
from these rows: a preload with a `fetchpriority`, a print stylesheet with
`high`, and an async, deferred or module script with `high` or `low`.

The crate is derived as the BoringSSL tree is: `scripts/http2-source.sh`
takes the tarball `Cargo.lock` pins, checks its sha256, applies the patch and
names the directory after the hash of the script and the patch. `paths` in
`.cargo/config.toml` puts it in the place of the published crate, so
`Cargo.lock` and `deny.toml` do not change here either. Cargo fails without
the directory, and `kage-http` calls a method only the patch has, so it does
not compile with the published crate. Cargo says nothing of an override that
is out of date: `scripts/patched-crates.test.mjs` compares the path with the
lockfile, the script and the patch, and `just deny` derives the crate afresh.
The patch goes once a published http2 and wreq take a priority per request.

## Consequences

- **A bump of btls-sys, or of wreq or btls that moves it, is a re-patch.**
  Check the list of patches its `build/main.rs` applies against
  `UPSTREAM_PATCHES` in the script, rebase Kage's patch if it no longer
  applies (the script fails), put the new path
  (`scripts/boringssl-source.sh --path`) into `.cargo/config.toml`, and
  run the gate. `docs/runbooks/fingerprint-echo.md` has the steps.
- **The rule is Firefox 156's.** 108 stands for its cipher suites and
  extensions, so a new Firefox major checks it again (the runbook has the
  steps). The 18 profiles of wreq-util get the same number, though older
  ones send other lists, and what Firefox did in those majors was not
  checked; no engine of Kage's runs them.
- **The tree without Kage's patch is what stock btls-sys builds.**
  Compared on 2026-12-21 with the source btls-sys had patched itself in a
  stock build: 1435 files, none different. The fixtures of the 48 mapped
  profiles pass unchanged on the patched build.
- `cargo-deny` and `cargo-audit` judge btls-sys 0.5.6 as crates.io ships
  it and cannot see the patch. `docs/versions.md` records its hash, and
  an advisory on BoringSSL or btls-sys is checked against the patched
  code by hand.
- The licences travel with the tree (BoringSSL's Apache-2.0 `LICENSE`,
  btls-sys's MIT as `LICENSE-btls-sys`), and the SBOMs of the crates and
  of the released kage image record BoringSSL as a component of btls-sys
  with the patch as its pedigree.
- A crate that uses wreq without `kage-http` (`kage-browser`, which talks
  to the sidecar) is not checked for a stale tree when built alone. The
  `kage` binary always contains `kage-http` and always is.
- The patch goes once a published wreq has an option for the length. An
  issue asking for one is drafted; posting it is the owner's decision.
- Rejected: turning ECH GREASE off (no `fe0d` at all is a larger
  difference); level 1 off; accepting the difference; vendoring the crate
  (30 MB for a patch to three files).
