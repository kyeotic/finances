-- Notifications for new charges (docs/notifications.md).

-- The key that this server proves itself with to Apple's push service. A device only takes notifications
-- signed with the one it was turned on with.
CREATE TABLE push_key (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    private_key  TEXT NOT NULL                      -- P-256, base64url
);

-- Where a user turned notifications on.
CREATE TABLE push_devices (
    endpoint    TEXT PRIMARY KEY,                   -- the device's address at Apple
    user_id     TEXT NOT NULL REFERENCES users (id),
    p256dh      TEXT NOT NULL,                      -- the device's public key, base64url
    auth        TEXT NOT NULL,                      -- a secret shared with the device, base64url
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
CREATE INDEX push_devices_user ON push_devices (user_id);

-- A purchase to notify about, or that was. If its pending transaction disappears and another one takes its
-- place, the row moves to that one.
CREATE TABLE push_charges (
    transaction_id  TEXT PRIMARY KEY REFERENCES transactions (id) ON DELETE CASCADE,
    user_id         TEXT NOT NULL REFERENCES users (id),
    queued_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    sent_at         TEXT                            -- NULL: not yet
);
CREATE INDEX push_charges_user ON push_charges (user_id, sent_at);
