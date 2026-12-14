-- How far the user has read each context, keyed by Context::key: the latest
-- activity by someone else they saw in it. Newer activity makes the context
-- unread. marked_unread keeps it unread by hand until the user reads it again.
CREATE TABLE context_reads (
    context_key TEXT PRIMARY KEY NOT NULL,
    read_at TEXT NOT NULL,
    marked_unread INTEGER NOT NULL DEFAULT 0 CHECK (marked_unread IN (0, 1))
) WITHOUT ROWID;

-- Activity before since counts as read. It is the first launch that keeps
-- read state, so existing work does not all show as unread.
CREATE TABLE read_baseline (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    since TEXT NOT NULL
);

INSERT INTO
    read_baseline (id, since)
VALUES
    (1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));
