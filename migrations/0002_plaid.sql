-- Bank logins linked through Plaid (docs/plaid.md).

-- Plaid Link sessions we started. The server asks Plaid for their result when the user comes back.
CREATE TABLE plaid_links (
    id           TEXT PRIMARY KEY,                  -- ULID
    user_id      TEXT NOT NULL REFERENCES users (id),
    environment  TEXT NOT NULL,                     -- sandbox or production
    link_token   TEXT NOT NULL,                     -- short-lived, and useless without our Plaid secret
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    expires_at   INTEGER NOT NULL,                  -- Unix seconds, after which its result is lost
    finished_at  TEXT                               -- when its items were stored
);
CREATE INDEX plaid_links_user ON plaid_links (user_id, id);

-- A Plaid Item: one login at one bank, covering the accounts the user chose to share.
CREATE TABLE plaid_items (
    id                   TEXT PRIMARY KEY,          -- ULID
    user_id              TEXT NOT NULL REFERENCES users (id),
    environment          TEXT NOT NULL,             -- its token only works there
    item_id              TEXT NOT NULL UNIQUE,      -- Plaid's id
    institution_id       TEXT,
    institution_name     TEXT,
    access_token_sealed  TEXT NOT NULL,             -- never in the clear: sealed with PLAID_TOKEN_KEY
    access_token_key_id  TEXT NOT NULL,             -- which key sealed it
    created_at           TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX plaid_items_user ON plaid_items (user_id, id);
