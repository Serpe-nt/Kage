-- The host a session was opened for (QA round four's F248; spec §5, §14).
-- `POST /v1/sessions` with a `domain` records it, normalized, when the
-- session is new; the scout of the host's site is then chosen among the
-- personas that hold no open session for it, so that a session's persona
-- never becomes the scout of the site it was opened to read. `NULL`: a
-- session opened for no host, as every one opened before.
--
-- No index: the scout's choice matches the host to its site by suffix,
-- which an index on the column cannot serve, over the open sessions only.

ALTER TABLE sessions ADD COLUMN domain text;
