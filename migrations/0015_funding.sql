-- Envelopes hold money (docs/envelopes.md). Income funds them, and transactions empty them.

-- An income of the user. Its deposit triggers the funding; the frequency is only what to expect.
CREATE TABLE funding_schedules (
    id           TEXT PRIMARY KEY,                  -- ULID
    user_id      TEXT NOT NULL REFERENCES users (id),
    name         TEXT NOT NULL COLLATE NOCASE,
    frequency    TEXT NOT NULL,                     -- weekly, every_two_weeks, twice_a_month or monthly
    merchant_id  TEXT REFERENCES merchants (id),    -- who pays. NULL: only the user funds
    min_cents    INTEGER NOT NULL DEFAULT 0,        -- a smaller deposit doesn't fund
    since        TEXT NOT NULL,                     -- YYYY-MM-DD, when the user chose who pays: older deposits don't fund
    deleted      INTEGER NOT NULL DEFAULT 0,        -- its fundings stay
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX funding_schedules_user ON funding_schedules (user_id, id);

-- Each time a schedule funded its envelopes.
CREATE TABLE fundings (
    id              TEXT PRIMARY KEY,               -- ULID
    user_id         TEXT NOT NULL REFERENCES users (id),
    schedule_id     TEXT NOT NULL REFERENCES funding_schedules (id),
    transaction_id  TEXT REFERENCES transactions (id) ON DELETE SET NULL,   -- the deposit. NULL: the user did it
    date            TEXT NOT NULL,
    undone          INTEGER NOT NULL DEFAULT 0,     -- the user took it back; kept, so that its deposit doesn't fund again
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX fundings_schedule ON fundings (schedule_id, date);

-- The day each deposit had when a schedule first saw it. A source may move it later, which must not make a
-- deposit fund that was too close to another.
CREATE TABLE funding_deposits (
    user_id         TEXT NOT NULL REFERENCES users (id),
    schedule_id     TEXT NOT NULL REFERENCES funding_schedules (id),
    transaction_id  TEXT NOT NULL REFERENCES transactions (id) ON DELETE CASCADE,
    date            TEXT NOT NULL,
    PRIMARY KEY (schedule_id, transaction_id)
);
CREATE INDEX funding_deposits_transaction ON funding_deposits (transaction_id);

-- The balance is known from the end of this day on: older transactions don't count. NULL: the user
-- hasn't given one yet.
ALTER TABLE envelopes ADD COLUMN since TEXT;
ALTER TABLE envelopes ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
-- How it's funded. NULL: it isn't.
ALTER TABLE envelopes ADD COLUMN schedule_id TEXT REFERENCES funding_schedules (id);
ALTER TABLE envelopes ADD COLUMN amount_cents INTEGER;      -- to add each time, or to have by `due`
ALTER TABLE envelopes ADD COLUMN stop_cents INTEGER;        -- without `due`: the balance to stop at. NULL: none
ALTER TABLE envelopes ADD COLUMN due TEXT;                  -- YYYY-MM-DD
ALTER TABLE envelopes ADD COLUMN repeat_months INTEGER;     -- `due` comes again every so many months. NULL: once

-- What went in and out of an envelope besides transactions.
CREATE TABLE envelope_entries (
    id           TEXT PRIMARY KEY,                  -- ULID
    user_id      TEXT NOT NULL REFERENCES users (id),
    envelope_id  TEXT NOT NULL REFERENCES envelopes (id),
    date         TEXT NOT NULL,
    kind         TEXT NOT NULL,                     -- start, funding, move or correction
    cents        INTEGER NOT NULL,
    funding_id   TEXT REFERENCES fundings (id),
    other_id     TEXT REFERENCES envelopes (id),    -- a move's other envelope
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX envelope_entries_envelope ON envelope_entries (envelope_id, date);
CREATE INDEX envelope_entries_funding ON envelope_entries (funding_id);

-- The envelope of a category's transactions, from a day on. It wins over Beacon's bucket and loses to
-- a transaction's own `user_envelope_id`.
CREATE TABLE category_envelopes (
    user_id      TEXT NOT NULL REFERENCES users (id),
    category_id  TEXT NOT NULL REFERENCES categories (id),
    since        TEXT NOT NULL,                     -- YYYY-MM-DD; until the next row's
    envelope_id  TEXT REFERENCES envelopes (id),    -- NULL: Beacon's again
    PRIMARY KEY (category_id, since)
);
CREATE INDEX category_envelopes_user ON category_envelopes (user_id);
