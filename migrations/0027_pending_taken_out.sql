-- Whether the bank's balance already has pending charges taken out (docs/safe-to-spend.md). The user says so.
ALTER TABLE accounts ADD COLUMN pending_taken_out INTEGER NOT NULL DEFAULT 1;
