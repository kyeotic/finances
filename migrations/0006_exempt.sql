-- The user leaves this transaction out of the analysis. No source says so: Beacon's export doesn't
-- include its "Exclude from Insights".
ALTER TABLE transactions ADD COLUMN exempt INTEGER NOT NULL DEFAULT 0;
