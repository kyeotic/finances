-- What came through a webhook with the debug receiver, as it was sent (docs/deployment.md, "Webhooks"). Only
-- the newest are kept, and they go with their webhook.
CREATE TABLE webhook_requests (
    id           TEXT PRIMARY KEY,                  -- ULID
    webhook_id   TEXT NOT NULL REFERENCES webhooks (id) ON DELETE CASCADE,
    user_id      TEXT NOT NULL REFERENCES users (id),
    delivery_id  TEXT NOT NULL,                     -- the sender's, the same each time it tries
    about        TEXT,                              -- the email's subject, or the request's type
    body         TEXT NOT NULL,
    received_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (webhook_id, delivery_id)
);
CREATE INDEX webhook_requests_user ON webhook_requests (user_id);
