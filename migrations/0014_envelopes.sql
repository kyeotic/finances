-- Buckets are envelopes now. Beacon still calls them buckets (crates/server/src/beacon.rs).
ALTER TABLE buckets RENAME TO envelopes;
ALTER TABLE transactions RENAME COLUMN bucket_id TO envelope_id;
ALTER TABLE transactions RENAME COLUMN user_bucket_id TO user_envelope_id;
ALTER TABLE transaction_reports RENAME COLUMN bucket_key TO envelope_key;
UPDATE aliases SET kind = 'envelope' WHERE kind = 'bucket';
