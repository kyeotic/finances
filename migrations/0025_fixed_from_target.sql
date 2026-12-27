-- The rule 'fixed' works its amount out from the target and how often it comes again (docs/envelopes.md), so
-- `amount_cents` isn't used any more. An envelope whose target doesn't come again has nothing to work it out from.
UPDATE envelopes SET schedule_id = NULL, rule = NULL, stop_cents = NULL
    WHERE rule = 'fixed' AND (target_cents IS NULL OR due IS NULL OR (repeat_weeks IS NULL AND repeat_months IS NULL));
