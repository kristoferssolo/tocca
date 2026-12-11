-- User-applied snooze or settle overrides keyed by ThreadId.
CREATE TABLE thread_marks (
    thread_id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('snoozed', 'settled')),
    mark_at TEXT NOT NULL
) WITHOUT ROWID;

-- User-written notes, either attached to a thread or standalone (thread_id IS NULL).
CREATE TABLE notes (
    id TEXT PRIMARY KEY NOT NULL,
    thread_id TEXT,
    text TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX notes_thread_created ON notes (thread_id, created_at, id)
WHERE thread_id IS NOT NULL;

CREATE INDEX notes_created ON notes (created_at, id);

-- Latest synced contexts per external source, stored as JSON for fast startup loads.
CREATE TABLE cached_contexts (
    source TEXT NOT NULL CHECK (source IN ('jira', 'github', 'slack')),
    context_key TEXT NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (source, context_key)
);

-- Pull requests already posted to the review channel, with when they were shared.
CREATE TABLE shared_prs (
    repo TEXT NOT NULL,
    pr_number INTEGER NOT NULL CHECK (pr_number >= 0),
    shared_at TEXT NOT NULL,
    PRIMARY KEY (repo, pr_number)
) WITHOUT ROWID;

-- Per-source sync health: latest successful sync time and latest error message, if any.
CREATE TABLE sync_state (
    source TEXT PRIMARY KEY NOT NULL CHECK (source IN ('jira', 'github', 'slack')),
    last_synced_at TEXT,
    last_error TEXT
) WITHOUT ROWID;
