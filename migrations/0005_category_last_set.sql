-- When the user last put a transaction in this category themselves, for the recent ones that the
-- category picker offers first. NULL: never.
ALTER TABLE categories ADD COLUMN last_set_at TEXT;
