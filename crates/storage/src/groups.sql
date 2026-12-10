-- Groups of downloads made together (gallery, browser batch, playlist).
-- "key" joins the parts of a batch sent in pieces. Older downloads have no group.
CREATE TABLE groups (
    id INTEGER PRIMARY KEY,
    key TEXT UNIQUE,
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
ALTER TABLE downloads ADD COLUMN group_id INTEGER REFERENCES groups(id) ON DELETE SET NULL;
CREATE INDEX downloads_by_group ON downloads(group_id);
-- Removing the last item deletes the group.
CREATE TRIGGER groups_cleanup AFTER DELETE ON downloads
WHEN OLD.group_id IS NOT NULL
    AND NOT EXISTS (SELECT 1 FROM downloads WHERE group_id = OLD.group_id)
BEGIN
    DELETE FROM groups WHERE id = OLD.group_id;
END;
