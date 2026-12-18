-- Every standup the user saved, and what each one reported as done, so a
-- later draft does not report it again. A draft that is not saved yet has no
-- text, and the next draft replaces it.
CREATE TABLE standups (
    id INTEGER PRIMARY KEY NOT NULL,
    drafted_at TEXT NOT NULL,
    text TEXT,
    saved_at TEXT,
    CHECK ((text IS NULL) = (saved_at IS NULL))
);

CREATE TABLE standup_reports (
    standup_id INTEGER NOT NULL REFERENCES standups (id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL,
    detail TEXT NOT NULL,
    PRIMARY KEY (standup_id, thread_id, detail)
);

INSERT INTO
    standups (drafted_at, text, saved_at)
SELECT
    saved_at,
    text,
    saved_at
FROM
    standup_draft;

DROP TABLE standup_draft;
