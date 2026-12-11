-- Automatic after-merge ticket transitions already attempted, keyed by ticket.
-- merged_at is the latest pull request merge the attempt covered, so a later
-- merge can trigger another attempt while a failed or reverted one is not retried.
CREATE TABLE auto_transitions (
    ticket_key TEXT PRIMARY KEY NOT NULL,
    merged_at TEXT NOT NULL,
    attempted_at TEXT NOT NULL
) WITHOUT ROWID;
