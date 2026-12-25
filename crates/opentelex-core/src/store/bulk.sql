-- Version 2: mail that went to a list, and changes to many conversations at once.

-- Whether the headers say that it went to a list (List-Unsubscribe, List-Id or
-- Precedence). NULL: stored before this was kept. The headers themselves were
-- not, so the sync engine asks the server for them; see Store::unknown_bulk.
ALTER TABLE contents ADD COLUMN bulk INTEGER;
UPDATE contents SET bulk = 1 WHERE unsubscribe IS NOT NULL;
CREATE INDEX contents_bulk_unknown ON contents (account_id) WHERE bulk IS NULL;

-- A change to many conversations: first a preview, then applied, then maybe undone.
CREATE TABLE batches (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    -- What callers know it by. Random, so that none is hit by guessing.
    code          TEXT NOT NULL UNIQUE,
    action        TEXT NOT NULL CHECK (action IN ('trash', 'archive', 'read')),
    -- Conversations to change even though they are starred and so on.
    starred       INTEGER NOT NULL,
    attachments   INTEGER NOT NULL,
    replied       INTEGER NOT NULL,
    -- The list it was made from, as in thread_index.
    bucket        INTEGER NOT NULL,
    -- The newest contents.id at that time. Anything above it came later.
    newest        INTEGER NOT NULL,
    created_at    INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    applied_at    INTEGER,
    undone_at     INTEGER,
    -- What was really changed. Rows of batch_items can go, these stay.
    conversations INTEGER NOT NULL DEFAULT 0,
    messages      INTEGER NOT NULL DEFAULT 0
);

-- The conversations of a preview. No foreign key: one that is gone is skipped.
CREATE TABLE batch_threads (
    batch_id      INTEGER NOT NULL REFERENCES batches(id) ON DELETE CASCADE,
    thread_id     INTEGER NOT NULL,
    messages      INTEGER NOT NULL,
    -- Ended by the change, for undo.
    snoozed_until INTEGER,
    PRIMARY KEY (batch_id, thread_id)
) WITHOUT ROWID;

-- The messages that were changed, and between which folders they moved. By
-- content, since rows of messages are replaced when a move is synced.
CREATE TABLE batch_items (
    batch_id    INTEGER NOT NULL REFERENCES batches(id) ON DELETE CASCADE,
    content_id  INTEGER NOT NULL REFERENCES contents(id) ON DELETE CASCADE,
    from_folder INTEGER REFERENCES folders(id) ON DELETE SET NULL,
    to_folder   INTEGER REFERENCES folders(id) ON DELETE SET NULL,
    -- Why the server has not taken the change. It was taken back here too.
    error       TEXT,
    PRIMARY KEY (batch_id, content_id)
) WITHOUT ROWID;
CREATE INDEX batch_items_content ON batch_items (content_id);
CREATE INDEX batch_items_from ON batch_items (from_folder) WHERE from_folder IS NOT NULL;
CREATE INDEX batch_items_to ON batch_items (to_folder) WHERE to_folder IS NOT NULL;
