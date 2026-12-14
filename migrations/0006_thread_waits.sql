-- Work items the user put in Waiting by hand, keyed by ThreadId. Activity by
-- someone else after waited_at ends the wait, and so does anything that asks
-- the user and is not in baseline, a JSON array of what already asked when
-- the wait was set. remind_at, when set, brings the item back to My work if
-- the wait still holds then.
CREATE TABLE thread_waits (
    thread_id TEXT PRIMARY KEY NOT NULL,
    waited_at TEXT NOT NULL,
    remind_at TEXT,
    baseline TEXT NOT NULL
) WITHOUT ROWID;
