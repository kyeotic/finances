-- The envelope that holds the money for a credit card's bill, from the end of a day on (docs/envelopes.md).
CREATE TABLE card_envelopes (
    user_id      TEXT NOT NULL REFERENCES users (id),
    account_id   TEXT NOT NULL REFERENCES accounts (id),
    since        TEXT NOT NULL,                     -- YYYY-MM-DD; the day after it is the first that counts
    envelope_id  TEXT REFERENCES envelopes (id),    -- NULL: none
    PRIMARY KEY (account_id, since)
);
CREATE INDEX card_envelopes_user ON card_envelopes (user_id);
