-- The groups of envelopes, which can be empty (docs/envelopes.md). `envelopes.group_name` is the name of one, and
-- `envelopes.group_color` isn't used any more.
CREATE TABLE envelope_groups (
    id       TEXT PRIMARY KEY,                      -- ULID
    user_id  TEXT NOT NULL REFERENCES users (id),
    name     TEXT NOT NULL COLLATE NOCASE,
    color    TEXT,                                  -- `#rrggbb`, of its heading
    UNIQUE (user_id, name)
);
-- An envelope is in one group at most, so its id is as good as a new one.
INSERT INTO envelope_groups (id, user_id, name, color)
    SELECT MIN(id), user_id, group_name, MAX(group_color) FROM envelopes
    WHERE group_name IS NOT NULL GROUP BY user_id, group_name;
