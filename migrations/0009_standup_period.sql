-- What each standup covered, so the next one reports from where it stopped
-- even when a scheduled meeting in between was not held. Both are null when a
-- draft was dropped before it was saved, as its period is no longer known.
ALTER TABLE standups ADD COLUMN covered_from TEXT;

ALTER TABLE standups ADD COLUMN meeting_at TEXT;

-- Earlier standups did not record their meeting. The time they were drafted
-- is where their report stopped, so it stands in.
UPDATE standups SET meeting_at = drafted_at;
