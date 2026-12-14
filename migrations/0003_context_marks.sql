-- Statuses the user set by hand on one context of a thread, keyed by
-- Context::key. auto_turn is the derived turn the status was set over, so a
-- change in it, or a newer message from someone else, ends the status.
CREATE TABLE context_marks (
    context_key TEXT PRIMARY KEY NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('needs_reply', 'waiting', 'done')),
    auto_turn TEXT NOT NULL CHECK (auto_turn IN ('mine', 'new', 'theirs', 'done')),
    marked_at TEXT NOT NULL
) WITHOUT ROWID;
