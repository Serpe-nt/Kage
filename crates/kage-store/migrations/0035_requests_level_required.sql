-- A request's level decides its path (spec §8.1, §25), so the path is not
-- stored beside it, and every request has one. A row of 1.x, which had no
-- level, stops this migration: Kage 3.0 reads no database of 1.x.
ALTER TABLE requests DROP COLUMN render;
ALTER TABLE requests ALTER COLUMN level SET NOT NULL;
