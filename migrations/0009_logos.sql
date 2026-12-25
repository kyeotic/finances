-- Merchants' logos, kept here so that each is fetched only once and stays when its source is gone.
CREATE TABLE logos (
    user_id   TEXT NOT NULL REFERENCES users (id),
    url       TEXT NOT NULL,                     -- where its source had it: `transaction_reports.logo_url`
    image     TEXT NOT NULL,                     -- the file, in base64
    saved_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    PRIMARY KEY (user_id, url)
);
