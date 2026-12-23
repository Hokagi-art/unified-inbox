-- Folders: the two fixed views live in code, these are the person's own.
--
-- A folder is a name and a position in the strip. Membership is a join table, because a
-- conversation can sit in more than one folder, and because a conversation that leaves one folder
-- must not leave the others.
--
-- Both tables cascade on delete: deleting a folder removes its memberships, and nothing else.

CREATE TABLE IF NOT EXISTS folders (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    position   INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS thread_folders (
    folder_id TEXT NOT NULL REFERENCES folders (id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL,
    added_at  TEXT NOT NULL,
    PRIMARY KEY (folder_id, thread_id)
);

CREATE INDEX IF NOT EXISTS idx_thread_folders_thread ON thread_folders (thread_id);
