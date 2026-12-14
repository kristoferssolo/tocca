-- Contexts the user put in a work item by hand, keyed by Context::key. They
-- override automatic grouping. A ticket's key carries the ticket's whole work
-- item along. thread_id NULL gives the context a work item of its own.
-- added_at is set for a ticket the user added, which Jira sync then fetches
-- even when it is assigned to someone else.
CREATE TABLE placements (
    context_key TEXT PRIMARY KEY NOT NULL,
    thread_id TEXT,
    added_at TEXT
) WITHOUT ROWID;
