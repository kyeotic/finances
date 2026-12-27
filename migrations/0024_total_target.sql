-- With the rule 'total', what was spent from the envelope since this day counts as saved: YYYY-MM-DD.
ALTER TABLE envelopes ADD COLUMN total_from TEXT;
