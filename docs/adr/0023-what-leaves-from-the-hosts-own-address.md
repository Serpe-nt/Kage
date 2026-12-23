# ADR 0023: What leaves from the host's own address under the pool

Status: accepted on 2026-12-22 by the owner: "Yes, and fix the rule". The
choice as it was put: "The list is fetched from your server's own address,
only from the https URL you configured. The rule and documents are
corrected to name every direct call: webhooks, address lookup, proxy
provider's API or list, reputation lookup. Scraped sites still never see
your address." It amends
[ADR 0012](0012-camouflage-levels-and-egress.md) and D50.

## Context

ADR 0012 says that under `egress.mode: proxies` nothing leaves from the
host's own address. It was never meant, or true, of everything: a webhook
goes to the operator's receiver directly, the leak check has to learn the
host's address from an echo, Webshare's API is asked without a proxy, and
so is AbuseIPDB. Each document named some of them: the spec's egress
section two, its private-network section a webhook as "the one request",
the proxies runbook a table without Webshare's API.

The `list_url` provider (F70) reads a vendor's proxy list at a URL. It
cannot do that through the pool, which is empty until the list was read,
so it is one more such request, and the rule had to say what it means.

## Decision

1. **Under `egress.mode: proxies` no request to a site leaves from the
   host's own address.** That is what the rule is for, and it has no
   exception: no page, asset, `robots.txt`, sitemap, redirect hop or
   warm-up visit, at any level.
2. **What does leave from it goes to two groups of receivers.**

   *Outside services, a closed list:*

   | What | To whom |
   |---|---|
   | webhooks | the receivers the operator allowed (`webhooks.allowed_origins`) |
   | the lookup of the host's own address | `proxies.health.host_ip_url` |
   | the proxy provider's API or list | Webshare's API, or the https URLs in `list_url.sources` |
   | reputation lookups | `reputation.base_url`, only with a key |

   *The operator's own services, at addresses the operator configures:* the
   sidecars, the database, and the trace collector. The collector is off
   unless `telemetry.otlp_endpoint` is set (`SIDECAR_OTLP_ENDPOINT` for the
   spans a sidecar sends itself), and its address may lie outside the
   operator's network.

   The table with the settings, the times and what each of them learns is
   in one place, `docs/runbooks/proxies.md`, "What leaves from the host's
   own address"; every other document points there.
3. **The list of outside services grows only by the owner's word.** A test
   (`crates/kage/tests/direct_calls.rs`) fails when a source file builds an
   HTTP client that uses no proxy and is not known to it, or a second one
   beside a known one. It reads Kage's crates for the ways wreq builds a
   client; it does not see a raw connection, or what a sidecar does.
4. A proxy list is asked for only at the https URL the operator
   configured, follows no redirect, is read up to a cap, and its URL is
   treated as the secret it usually holds (spec §7.1).

Under `egress.mode: direct` nothing changes: everything leaves from the
host's own address.

## Consequences

- A vendor whose list is read, like one whose API is asked, learns the
  host's address and the times Kage syncs. A vendor that lets the host in
  by its address knows it anyway.
- Nothing about a scraped site changes: which address a site sees, and that
  the pool and the host's address never take turns, stays as ADR 0012 has
  it.
