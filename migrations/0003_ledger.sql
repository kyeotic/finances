-- Transactions from any source (docs/transactions.md).

-- A real account. What each source calls it is in account_sources.
CREATE TABLE accounts (
    id           TEXT PRIMARY KEY,                  -- ULID
    user_id      TEXT NOT NULL REFERENCES users (id),
    name         TEXT NOT NULL,
    institution  TEXT,
    type         TEXT,                              -- Plaid's subtype, such as checking
    mask         TEXT,                              -- last digits
    sandbox      INTEGER NOT NULL DEFAULT 0,        -- made up by Plaid's sandbox: never shown in production
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX accounts_user ON accounts (user_id, id);

-- An account as one source knows it. Nothing is imported for it until the user says which account
-- it is.
CREATE TABLE account_sources (
    id             TEXT PRIMARY KEY,                -- ULID
    user_id        TEXT NOT NULL REFERENCES users (id),
    source         TEXT NOT NULL,                   -- plaid or beacon
    external_key   TEXT NOT NULL,                   -- the source's name for it: Plaid's account_id changes with every link
    account_id     TEXT REFERENCES accounts (id),   -- NULL until the user chooses
    name           TEXT NOT NULL,
    institution    TEXT,
    type           TEXT,
    mask           TEXT,
    sandbox        INTEGER NOT NULL DEFAULT 0,
    created_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (user_id, source, external_key)
);

CREATE TABLE merchants (
    id          TEXT PRIMARY KEY,                   -- ULID
    user_id     TEXT NOT NULL REFERENCES users (id),
    name        TEXT NOT NULL COLLATE NOCASE,
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (user_id, name)
);

CREATE TABLE categories (
    id          TEXT PRIMARY KEY,                   -- ULID
    user_id     TEXT NOT NULL REFERENCES users (id),
    folder      TEXT NOT NULL COLLATE NOCASE,
    name        TEXT NOT NULL COLLATE NOCASE,
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (user_id, folder, name)
);

CREATE TABLE buckets (
    id          TEXT PRIMARY KEY,                   -- ULID
    user_id     TEXT NOT NULL REFERENCES users (id),
    name        TEXT NOT NULL COLLATE NOCASE,
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (user_id, name)
);

-- Which merchant, category or bucket a source's own name for one means. It's what lets the user
-- rename theirs: the next import still finds it by the source's name.
CREATE TABLE aliases (
    user_id       TEXT NOT NULL REFERENCES users (id),
    source        TEXT NOT NULL,
    kind          TEXT NOT NULL,                    -- merchant, category or bucket
    external_key  TEXT NOT NULL,
    target_id     TEXT NOT NULL,                    -- in the table of that kind
    PRIMARY KEY (user_id, source, kind, external_key)
);

-- One row per real transaction. The user's edits are apart from what the sources say, and win.
CREATE TABLE transactions (
    id                TEXT PRIMARY KEY,             -- ULID
    user_id           TEXT NOT NULL REFERENCES users (id),
    account_id        TEXT NOT NULL REFERENCES accounts (id),
    -- Worked out from its reports after every import (store/ledger.rs, `resolve`).
    live              INTEGER NOT NULL DEFAULT 1,   -- 0 once every source has withdrawn it
    date              TEXT NOT NULL,                -- authorized, else posted
    posted_date       TEXT,
    amount_cents      INTEGER NOT NULL,             -- negative: money out
    pending           INTEGER NOT NULL DEFAULT 0,
    description       TEXT NOT NULL,
    note              TEXT,
    merchant_id       TEXT REFERENCES merchants (id),
    category_id       TEXT REFERENCES categories (id),
    bucket_id         TEXT REFERENCES buckets (id),
    -- The user's edits. NULL: none.
    user_description  TEXT,
    user_note         TEXT,
    user_merchant_id  TEXT REFERENCES merchants (id),
    user_category_id  TEXT REFERENCES categories (id),
    user_bucket_id    TEXT REFERENCES buckets (id),
    created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX transactions_date ON transactions (user_id, date, id);
CREATE INDEX transactions_match ON transactions (user_id, account_id, amount_cents, date);

-- What one source says about a transaction.
CREATE TABLE transaction_reports (
    id                 TEXT PRIMARY KEY,            -- ULID
    user_id            TEXT NOT NULL REFERENCES users (id),
    transaction_id     TEXT NOT NULL REFERENCES transactions (id),
    account_source_id  TEXT NOT NULL REFERENCES account_sources (id),
    source             TEXT NOT NULL,
    external_id        TEXT NOT NULL,               -- the source's id, or one made from the row
    date               TEXT NOT NULL,
    posted_date        TEXT,
    amount_cents       INTEGER NOT NULL,
    pending            INTEGER NOT NULL,
    raw_description    TEXT NOT NULL,               -- the bank's text
    description        TEXT NOT NULL,
    note               TEXT,
    merchant_key       TEXT,                        -- these three are aliases.external_key
    category_key       TEXT,
    bucket_key         TEXT,
    payload            TEXT NOT NULL,               -- everything the source sent, as JSON
    removed_at         TEXT,                        -- the source withdrew it
    created_at         TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (account_source_id, external_id)
);
CREATE INDEX transaction_reports_transaction ON transaction_reports (transaction_id);
CREATE INDEX transaction_reports_user ON transaction_reports (user_id, source);

-- Pairs that look like one transaction, which the user said are two. a < b.
CREATE TABLE not_duplicates (
    user_id  TEXT NOT NULL REFERENCES users (id),
    a        TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    b        TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, a, b)
);

-- Where the next /transactions/sync continues. NULL: from the start.
ALTER TABLE plaid_items ADD COLUMN sync_cursor TEXT;
