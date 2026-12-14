-- When the user last read each context, keyed by Context::key. A message from
-- someone else after read_at makes the context unread. marked_unread keeps it
-- unread by hand until the user reads it again.
CREATE TABLE context_reads (
    context_key TEXT PRIMARY KEY NOT NULL,
    read_at TEXT NOT NULL,
    marked_unread INTEGER NOT NULL DEFAULT 0 CHECK (marked_unread IN (0, 1))
) WITHOUT ROWID;

-- Activity before since counts as read. It starts at the first launch that
-- keeps read state, so existing work does not all show as unread, and moves
-- forward when the user marks everything read.
CREATE TABLE read_baseline (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    since TEXT NOT NULL
);

INSERT INTO
    read_baseline (id, since)
VALUES
    (1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));
