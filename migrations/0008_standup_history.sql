-- Every standup the user saved, and what each one reported as done, so a
-- later draft does not report it again. A draft that is not saved yet has no
-- text, and a later draft replaces it.
CREATE TABLE standups (
    id INTEGER PRIMARY KEY NOT NULL,
    drafted_at TEXT NOT NULL,
    text TEXT,
    saved_at TEXT,
    CHECK ((text IS NULL) = (saved_at IS NULL))
);

-- `evidence` names the pull request, ticket, message, or work item that showed
-- the work was finished, so a changed title does not report it again.
CREATE TABLE standup_reports (
    standup_id INTEGER NOT NULL REFERENCES standups (id) ON DELETE CASCADE,
    evidence TEXT NOT NULL,
    PRIMARY KEY (standup_id, evidence)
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
