-- What time a transaction was made, and its merchant's logo, from the sources that say.

-- UTC, `YYYY-MM-DDTHH:MM:SSZ`. NULL: the source only gave a day, as most do.
ALTER TABLE transaction_reports ADD COLUMN time TEXT;
ALTER TABLE transaction_reports ADD COLUMN logo_url TEXT;
-- Worked out from the reports, with `date`.
ALTER TABLE transactions ADD COLUMN time TEXT;
