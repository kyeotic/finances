-- The category the user gave a merchant's transactions, from a day on. It wins over the sources'
-- category and loses to a transaction's own `user_category_id` (docs/transactions.md).
CREATE TABLE merchant_defaults (
    user_id      TEXT NOT NULL REFERENCES users (id),
    merchant_id  TEXT NOT NULL REFERENCES merchants (id),
    since        TEXT NOT NULL,                     -- YYYY-MM-DD, or '' for from the start; until the next row's
    category_id  TEXT REFERENCES categories (id),   -- NULL: the sources' again
    PRIMARY KEY (merchant_id, since)
);
CREATE INDEX merchant_defaults_user ON merchant_defaults (user_id);
