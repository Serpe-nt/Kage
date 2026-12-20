-- The addresses an attempt went through before its `final_url`: the one
-- asked for and every redirect after it (spec §14, F53). A request taken up
-- again judges each of them by the `robots.txt` of its site and by a
-- crawl's `deny` patterns before it asks anything, as the attempt's own
-- judgement would have. Empty: no response came, none but to the address
-- asked for, or the attempt was stored before this column existed.

ALTER TABLE attempts ADD COLUMN redirects text[] NOT NULL DEFAULT '{}';
