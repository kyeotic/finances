-- The signed webhook requests that a receiver couldn't process, for the user to see (docs/deployment.md,
-- "Webhooks"). One goes when it's processed after all, or after 30 days.
CREATE TABLE webhook_failures (
    webhook_id   TEXT NOT NULL REFERENCES webhooks (id) ON DELETE CASCADE,
    user_id      TEXT NOT NULL REFERENCES users (id),
    delivery_id  TEXT NOT NULL,                     -- the sender's, the same each time it tries
    message_id   TEXT,                              -- the email's
    about        TEXT,                              -- the email's subject
    why          TEXT NOT NULL,
    tries        INTEGER NOT NULL DEFAULT 1,
    failed_at    TEXT NOT NULL,                     -- the last try
    PRIMARY KEY (webhook_id, delivery_id)
);
