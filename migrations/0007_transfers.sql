-- Money moved between the user's own accounts, which is neither spending nor income
-- (docs/transactions.md). It's a transfer if COALESCE(user_transfer, transfer).

-- Worked out after every import (store/ledger.rs, `find_transfers`).
ALTER TABLE transactions ADD COLUMN transfer INTEGER NOT NULL DEFAULT 0;
-- Its other side. NULL: not found, as when that account isn't here.
ALTER TABLE transactions ADD COLUMN transfer_with TEXT REFERENCES transactions (id) ON DELETE SET NULL;
-- The user's edit. NULL: none.
ALTER TABLE transactions ADD COLUMN user_transfer INTEGER;
