-- A persona's fingerprint no longer says how it is injected into a page:
-- nothing is (ADR 0009). The sidecar refuses a document with a field it does
-- not know, so the field leaves the stored ones. The rest of the document,
-- and with it all a site can see of the persona, stays as it was.
UPDATE personas SET fingerprint = fingerprint - 'inject' WHERE fingerprint ? 'inject';
