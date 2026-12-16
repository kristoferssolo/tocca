-- The standup draft the user last saved, as they edited it. Saving another
-- one replaces it.
CREATE TABLE standup_draft (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    text TEXT NOT NULL,
    saved_at TEXT NOT NULL
);
