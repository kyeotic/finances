-- The logos the user chose for merchants. They win over the sources', in `logos` (docs/transactions.md).
CREATE TABLE merchant_logos (
    merchant_id  TEXT PRIMARY KEY REFERENCES merchants (id),
    user_id      TEXT NOT NULL REFERENCES users (id),
    image        TEXT NOT NULL,                     -- the file, in base64
    saved_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX merchant_logos_user ON merchant_logos (user_id);
