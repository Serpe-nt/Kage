# ADR 0027: Kage reads no robots.txt

Status: accepted on 2026-12-24 by the owner: "we do not ask for them
anyway, kage must be human like, and asking for robots.txt is the biggest
red flag", and on the question whether the feature stays as an option:
"Remove it completely". It replaces D15 and D46 and amends ADR 0012, ADR
0023 and [spec §13, §14 and §25](../01-spec.md).

## Context

No person's browser asks for `/robots.txt`. Since M11 a site's file was
asked for only where the operator's policy said `report` or `enforce`
(D46), by one persona per site that read none of its pages, so that no
reader was marked. The shipped default was `ignore`.

The option had a price even where nobody used it: a parser and a matcher
of Kage's own, a cache with three kinds of answer, fetches and jobs that
waited for a file, rules for whose wish counted at each hop of a redirect,
and a choice of the scout that reached into sessions.

## Decision

1. **Kage asks no site for `robots.txt`**, at any level, under any setting.
   The policy key, the request's field, the verdict of a result, the
   command's option, the section `robots:` of the configuration, the
   outcome `robots_denied` with its reasons, the metrics and the table are
   gone. Each name is refused as an unknown one, so that nobody believes a
   rule is still kept.
2. **What a site's rules allow is the operator's to know and to keep to.**
   The means are the ones that stay: which addresses are asked for, a
   crawl's `allow` and `deny`, `min_level`, the pace and the breaker. The
   README and the runbooks say so.
3. **Sitemaps stay**, in a crawl that asks for them (`use_sitemaps`, off by
   default). `/sitemap.xml` is the one place Kage looks by itself, and what
   an index there names. A crawl may name the files of its seeds' sites
   (`sitemaps`), each held to a seed's checks.
4. **The scout stays, for two things.** Its name and its history come from
   the file that goes: it was the persona that asked for `robots.txt`, so
   that no reader had to. Now it is the persona that asks for a crawl's
   sitemaps and whose proxy is the site's level 0 exit where the pool has no
   plain exit of its own (D50). Both mark an address, which must not be a
   reader's. The quarantine stays for the same reason, as
   `egress.scout_quarantine`, and so does the rule that no persona is led to
   a page of a site whose scout it is. The `409` of a session names it
   `site.scout`.

## Consequences

- An operator who relied on `robots: enforce` has to write the paths into
  `deny`, and to look at the site's file by hand when it changes.
- A sitemap that only the file named is not found any more. The crawl names
  it in `sitemaps`.
- A fetch waits for no file, a job is never paused for one, and no session
  loses its persona to one.
- A site sees less than before: no request for `/robots.txt` from any
  address.
- The kept files and verdicts go with their table and column (migration
  0034).
