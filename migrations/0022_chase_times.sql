-- Chase's times are US Eastern, but Plaid passes them on as UTC (docs/transactions.md, "Days and times").
-- New ones are converted when they come in (`time_of_day` in plaid.rs). These came before that.
-- Daylight saving time goes from the second Sunday of March to the first of November.
UPDATE transaction_reports SET time = strftime('%Y-%m-%dT%H:%M:%SZ', time,
    CASE WHEN substr(time, 1, 10) >= date(substr(time, 1, 4) || '-03-08', 'weekday 0')
          AND substr(time, 1, 10) < date(substr(time, 1, 4) || '-11-01', 'weekday 0')
         THEN '+4 hours' ELSE '+5 hours' END)
WHERE source = 'plaid' AND time IS NOT NULL
  AND account_source_id IN (SELECT id FROM account_sources WHERE institution = 'Chase' AND sandbox = 0);

-- As `resolve` in store/ledger.rs works it out.
UPDATE transactions SET time = (SELECT r.time FROM transaction_reports r WHERE r.transaction_id = transactions.id
    ORDER BY r.date, r.time IS NULL, r.id DESC LIMIT 1)
WHERE time IS NOT NULL;
