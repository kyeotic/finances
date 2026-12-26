-- What an envelope should hold (docs/envelopes.md). `due` and `repeat_months` are the target's from now on.
ALTER TABLE envelopes ADD COLUMN target_cents INTEGER;      -- NULL: none
ALTER TABLE envelopes ADD COLUMN repeat_weeks INTEGER;      -- `due` comes again every so many weeks, instead of months
-- How `schedule_id` funds it: fixed (`amount_cents` each time), ready_by or catch_up. NULL: it doesn't.
ALTER TABLE envelopes ADD COLUMN rule TEXT;
UPDATE envelopes SET rule = 'ready_by', target_cents = amount_cents, amount_cents = NULL
    WHERE amount_cents IS NOT NULL AND due IS NOT NULL;
UPDATE envelopes SET rule = 'fixed' WHERE amount_cents IS NOT NULL;
-- The color of the group's heading, `#rrggbb`. The envelopes of a group have the same.
ALTER TABLE envelopes ADD COLUMN group_color TEXT;

-- The envelope of a merchant's transactions, from a day on. It wins over the category's.
CREATE TABLE merchant_envelopes (
    user_id      TEXT NOT NULL REFERENCES users (id),
    merchant_id  TEXT NOT NULL REFERENCES merchants (id),
    since        TEXT NOT NULL,                     -- YYYY-MM-DD; until the next row's
    envelope_id  TEXT REFERENCES envelopes (id),    -- NULL: its category's again
    PRIMARY KEY (merchant_id, since)
);
CREATE INDEX merchant_envelopes_user ON merchant_envelopes (user_id);
