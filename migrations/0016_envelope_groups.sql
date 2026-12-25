-- The heading an envelope is under, such as Utilities. NULL: none.
ALTER TABLE envelopes ADD COLUMN group_name TEXT COLLATE NOCASE;
