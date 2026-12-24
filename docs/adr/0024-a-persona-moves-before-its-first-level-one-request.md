# ADR 0024: A persona moves to its engine's browser before level 1 too

Status: accepted on 2026-12-24 (the owner: "Yes, move it first"; D61).
Amends [ADR 0011](0011-camoufox-156-line.md) (decision 4) and
[ADR 0017](0017-level-one-on-kages-own-profiles.md) (decision 7).

## Context

A persona keeps the major of the browser it was made for until its browser
is next opened. The engine then refuses the old document, the sidecar moves
it to the browser it runs, and Kage stores the new major, `User-Agent` and
http profile together (ADR 0011). Only level 2 and 3 work, a warm-up visit
and a browser self-test open a browser. Level 1 opens none and went by the
stored major. After an engine upgrade that had two effects:

- **No level 1 where it could be had (F315).** A Firefox persona stored as
  Firefox 152, for which there is no http profile, had no level 1, and
  gained it only once its browser opened.
- **An old major where the new one was due.** A persona stored on a major
  that has a profile would have gone on sending that major at level 1 after
  the next upgrade, until its browser opened.

A persona must never send a major at level 1 that its browser would not send
next.

## Decision

1. **Before its first level 1 request after an engine upgrade a persona is
   moved, as before its browser opens.** Kage asks the engine's sidecar for
   the move (`POST /v1/personas/upgrade`), checks and stores the answer,
   records `persona_browser_upgraded`, and sends the request as the moved
   persona. The call starts no browser, and answers from the build the
   sidecar runs, which is the one that opens the persona's browser.
2. **Level 1 is sent only by a persona of the configured major**
   (`engines.<engine>.browser_major`, without which no engine has level 1).
   One of that major is sent as it is stored and the sidecar is not asked.
   When the sidecar cannot be reached, runs another browser than the
   configuration names, or answers with anything the check refuses, the
   attempt fails as an opening of the browser does then, and nothing is sent
   to the site. A persona of a newer major than the configured one has no
   level 1: a browser never goes back.
3. **A persona that only waits for its move counts as one with level 1**
   when the scheduler looks for a persona and when a session is checked, so
   the request is served and not ended with `level_unavailable`.
4. **Only a persona that level 1 needs is moved**, the http path's self-test
   included, which tests what is sent. The others move when their browser
   opens, and so do all Chrome personas, which have no level 1.

**A limit:** where the image is newer than the configuration names, a
persona of the configured major goes on at level 1 with that major. Its
browser sends nothing in that state, because Kage refuses the move, and
sends the newer major once the setting is corrected. A site sees an update
that comes late, never a step back.

## What a site sees

The persona's old major before the upgrade, then the new one, at level 1 and
in its browser alike: a browser that updated itself.

## Alternatives

- **Open the browser first, then send level 1.** A site sees the same, and
  it costs a browser start per persona.
- **Move every persona when Kage starts.** A site sees the same. A sidecar
  that is not up at that moment, or an image replaced later, would still
  need the check before each request.
- **Trust `engines.<engine>.browser_major` alone.** With an image older than
  the setting level 1 would send a major that the browser does not have.
- **Leave it.** Both effects above stay.

## Consequences

- Level 1 needs the engine's sidecar once per persona and upgrade.
- The moved persona gets the http client of its new profile. Its cookies
  and what it remembers of a site's assets go with it; its TLS sessions do
  not, as after the restart of a real browser.
- A health probe goes on presenting the stored persona. It goes to the
  configured probe addresses, never to a site.
- One rule says who has level 1, `kage_persona::identity::at_level_one`: the
  scheduler, the API, the self-test and `kage persona show` go by it.
