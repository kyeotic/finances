-- A store may charge a purchase in two, such as an order and its driver's tip (docs/transactions.md, "Notes
-- from Amazon"). NULL: one transaction paid for it, or it waits.
ALTER TABLE purchases ADD COLUMN second_transaction_id TEXT REFERENCES transactions (id);
CREATE INDEX purchases_second_transaction ON purchases (second_transaction_id);
