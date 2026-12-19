# ADR 0015: A persona's keyboard follows its locale

Status: accepted on 2026-12-19 by the owner (round G, the review of
#115: "existing personas get the corrected layout at their next
context; no pinning, no stored layout, no migration").

## Context

The display a persona's browser runs on has a keyboard layout
(`setxkbmap`), so that `KeyboardEvent.code` relates to `key` as on the
keyboard of the persona's country (spec §10.4). The sidecar derives the
layout from the request's locale at every context open
(`keyboardLayoutOf` in `engine-core/src/display.ts`); nothing of it is
stored with the persona. The persona's locale may itself change: it
follows the persona's place when the address's geo record moves to
another country (spec §6.3), while seed, fingerprint, screen and profile
never change.

QA round four (typing-03, F243) found the mapping wrong for several
locales the generator gives. Only the region decided, else the language:
a Quebec persona (`fr-CA`) typed on France's AZERTY, Swiss French and
Italian personas on Swiss German, Luxembourg's French on AZERTY,
Romanian on the US layout. The fix (#115) maps by language and region
together, and, where Windows gives a locale another keyboard than a
Linux desktop does, by the operating system the persona claims
(Romanian on the standard layout).

The source of the mapping is Microsoft's "Default Input Profiles (Input Locales) in Windows"
(https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/default-input-locales-for-windows-language-packs,
updated 2024-09-02): fr-CA "Canadian French keyboard
(0C0C:00001009)" (xkb `ca(fr)`, for every claimed system; round 3 of
the review of #115 reverted a mapping to the Canadian Multilingual
Standard for Windows claims that the page does not support), ro-RO
"Romanian (Standard) keyboard (0418:00010418)" (`ro(std)` for Windows
claims; Linux's default is `ro`), es-US "Latin American keyboard
(540A:0000080A)", fr-CH "Swiss French (100C:0000100C)", pt-BR
"Portuguese (Brazil ABNT) (0416:00000416)", lb-LU "Luxembourgish
keyboard (046E:0000046E)" (xkb has no Luxembourgish layout; Kage uses
`ch(fr)`, taken to be the same keys, not checked key by key). macOS has
no such table that Kage knows of: a persona that claims macOS types as
one that claims Windows, unsourced.

A persona generated before the fix types on the old layout until its
next context, and on the corrected one after it: once, a page that has
seen it before could see its `code` values change for the same keys
(`a` on `KeyQ`, then on `KeyA`). Keeping the old layout for existing
personas ("pinning") would need the layout stored with the persona, a
contract field, a migration, and a way for a stored layout to follow
the locale when the place changes country.

## Decision

1. A persona's keyboard layout is derived from its locale and the
   operating system it claims, at every context open. It is not stored
   with the persona and has no contract field.
2. A corrected mapping applies to existing personas at their next
   context. There is no pinning and no migration (owner decision,
   2026-12-19).
3. A change of the mapping is a fix like any other: its CHANGELOG entry
   names the locales whose personas change keyboard.

## Consequences

- One change of `code` values for the same keys, once, for the personas
  of the locales a fix moves (with #115: `fr-CA`, `fr-CH`, `it-CH`,
  `fr-LU`, `lb-LU`, `ro-*`, `es-US` and Latin-American `es-*`, `pt-BR`,
  `de-LI`). A person who buys a new keyboard, or whose administrator
  fixes the layout setting, shows the same. A wrong layout kept for life
  would be a tell on every key.
- The layout follows the locale when the place changes country (§6.3)
  with nothing more to do, as before.
- A future fix to the mapping needs no data change either; it is tested
  by starting a display for every layout the mapping can return
  (`display.test.ts`) and by the letters of every generated locale's
  language (`x11.test.ts`).
