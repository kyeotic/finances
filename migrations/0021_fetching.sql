-- Fetching from Plaid every hour, and removing a bank (docs/plaid.md).

-- When its transactions were last stored. NULL: not yet.
ALTER TABLE plaid_items ADD COLUMN fetched_at TEXT;
-- Why the last fetch stored nothing. NULL: it did.
ALTER TABLE plaid_items ADD COLUMN fetch_failed TEXT;
-- When the user removed it. Its token is gone then, and its row stays for the accounts it had.
ALTER TABLE plaid_items ADD COLUMN removed_at TEXT;
