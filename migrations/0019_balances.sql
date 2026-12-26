-- What the banks say is in each account (docs/safe-to-spend.md).

-- checking or savings, if the user said which. NULL: what the bank says.
ALTER TABLE accounts ADD COLUMN user_kind TEXT;

-- What the bank says it is: checking, savings or card.
ALTER TABLE account_sources ADD COLUMN kind TEXT;
-- The Plaid item that the balance came with.
ALTER TABLE account_sources ADD COLUMN item_id TEXT REFERENCES plaid_items (id);
-- Of checking and savings. NULL: the bank didn't say.
ALTER TABLE account_sources ADD COLUMN balance_cents INTEGER;

-- When Plaid last got this item's balances from the bank. NULL: it doesn't say, so when it was linked.
ALTER TABLE plaid_items ADD COLUMN last_successful_update TEXT;
ALTER TABLE plaid_items ADD COLUMN needs_login INTEGER NOT NULL DEFAULT 0;

-- Until the next balance says it.
UPDATE account_sources SET kind = CASE type WHEN 'credit card' THEN 'card' WHEN 'savings' THEN 'savings' ELSE 'checking' END
WHERE source = 'plaid' AND type IN ('credit card', 'savings', 'checking');
