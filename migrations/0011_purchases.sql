-- What the user bought, as a store's emails say it (docs/transactions.md, "Notes from Amazon"), and the
-- webhooks that bring those emails.

-- What a store charged at once: a whole order, or one shipment of it.
CREATE TABLE purchases (
    id              TEXT PRIMARY KEY,               -- ULID
    user_id         TEXT NOT NULL REFERENCES users (id),
    store           TEXT NOT NULL,                  -- amazon
    order_number    TEXT NOT NULL,                  -- the store's
    amount_cents    INTEGER NOT NULL,               -- negative: money out
    description     TEXT NOT NULL,                  -- the note its transaction gets
    first_day       TEXT NOT NULL,                  -- YYYY-MM-DD: ordered
    last_day        TEXT NOT NULL,                  -- the latest email: shipped, or ordered
    shipped         INTEGER NOT NULL,
    transaction_id  TEXT REFERENCES transactions (id),  -- NULL while it waits for one
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX purchases_order ON purchases (user_id, store, order_number);
CREATE INDEX purchases_transaction ON purchases (transaction_id);

-- The addresses where other services send us something (docs/deployment.md, "Webhooks").
CREATE TABLE webhooks (
    id             TEXT PRIMARY KEY,                -- ULID, in its address
    user_id        TEXT NOT NULL REFERENCES users (id),
    name           TEXT NOT NULL,                   -- the user's
    receiver       TEXT NOT NULL,                   -- what processes its requests: amazon
    secret_sealed  TEXT,                            -- the sender's, sealed with PLAID_TOKEN_KEY. NULL until the user saves it
    secret_key_id  TEXT,                            -- which key sealed it
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX webhooks_user ON webhooks (user_id, id);

-- The webhook requests that told us of a purchase, so that one sent again changes nothing.
CREATE TABLE webhook_deliveries (
    user_id     TEXT NOT NULL REFERENCES users (id),
    id          TEXT NOT NULL,                      -- the sender's
    message_id  TEXT,                               -- the email's: Pigeon can send one again under a new id
    handled_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, id)
);
