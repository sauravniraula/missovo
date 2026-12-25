-- Every message row carries two states: what the user sees (folder_id, seen,
-- flagged) and what the server last reported (srv_*, uid). The difference
-- between them is exactly what the op queue has to replay.

CREATE TABLE accounts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    email        TEXT NOT NULL COLLATE NOCASE UNIQUE,
    display_name TEXT NOT NULL,
    color        TEXT NOT NULL,
    signature    TEXT NOT NULL DEFAULT '',
    auth         TEXT NOT NULL,
    server       TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'idle',
    last_error   TEXT,
    last_sync    INTEGER
);

CREATE TABLE folders (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id     INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    path           TEXT NOT NULL,
    name           TEXT NOT NULL,
    role           TEXT NOT NULL,
    uid_validity   INTEGER NOT NULL DEFAULT 0,
    uid_next       INTEGER NOT NULL DEFAULT 0,
    highest_modseq INTEGER NOT NULL DEFAULT 0,
    lowest_uid     INTEGER,
    backfill_done  INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account_id, path)
);

-- Aggregates are rewritten by threads::refresh whenever a message changes.
-- A thread that loses its last message is kept for a while (emptied_at), so
-- mail moved by another client comes back to the same thread.
CREATE TABLE threads (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    subject         TEXT NOT NULL DEFAULT '',
    participants    TEXT NOT NULL DEFAULT '[]',
    snippet         TEXT NOT NULL DEFAULT '',
    date            INTEGER NOT NULL DEFAULT 0,
    message_count   INTEGER NOT NULL DEFAULT 0,
    unread          INTEGER NOT NULL DEFAULT 0,
    starred         INTEGER NOT NULL DEFAULT 0,
    has_attachments INTEGER NOT NULL DEFAULT 0,
    category        TEXT,
    gist            TEXT,
    snoozed_until   INTEGER,
    summary         TEXT,
    summary_stale   INTEGER NOT NULL DEFAULT 0,
    emptied_at      INTEGER
);
CREATE INDEX threads_account ON threads (account_id);
CREATE INDEX threads_snoozed ON threads (snoozed_until) WHERE snoozed_until IS NOT NULL;
CREATE INDEX threads_emptied ON threads (emptied_at) WHERE emptied_at IS NOT NULL;

-- One row per list a thread shows up in: a folder id, or a negative number
-- for a view (threads::view_bucket). Listing is a range scan of the key.
CREATE TABLE thread_index (
    bucket     INTEGER NOT NULL,
    date       INTEGER NOT NULL,
    thread_id  INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL,
    unread     INTEGER NOT NULL,
    category   TEXT,
    PRIMARY KEY (bucket, date, thread_id)
) WITHOUT ROWID;
CREATE INDEX thread_index_thread ON thread_index (thread_id);

-- Every Message-ID seen in a header, whether or not the message is here.
-- present: a message with this id has been stored at some point.
CREATE TABLE refs (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    message_id TEXT NOT NULL,
    thread_id  INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    present    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, message_id)
) WITHOUT ROWID;
CREATE INDEX refs_thread ON refs (thread_id);

-- What a message says, shared by its copies in several folders.
CREATE TABLE contents (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id      INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    thread_id       INTEGER NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    message_id      TEXT NOT NULL,
    hash            TEXT NOT NULL,
    from_name       TEXT NOT NULL,
    from_email      TEXT NOT NULL,
    subject         TEXT NOT NULL,
    date            INTEGER NOT NULL,
    snippet         TEXT NOT NULL,
    outgoing        INTEGER NOT NULL,
    has_attachments INTEGER NOT NULL,
    remote_images   INTEGER NOT NULL,
    recipients      TEXT NOT NULL,
    cc              TEXT NOT NULL,
    reply_to        TEXT NOT NULL,
    refs            TEXT NOT NULL,
    unsubscribe     TEXT,
    UNIQUE (account_id, message_id, hash)
);
CREATE INDEX contents_thread ON contents (thread_id, date, has_attachments);
-- Narrow, for searches that match a large part of all mail.
CREATE INDEX contents_search ON contents (id, thread_id, date, has_attachments);

CREATE TABLE bodies (
    content_id INTEGER PRIMARY KEY REFERENCES contents(id) ON DELETE CASCADE,
    text       TEXT NOT NULL,
    html       TEXT
);

-- One row per copy in a folder.
CREATE TABLE messages (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    content_id    INTEGER NOT NULL REFERENCES contents(id) ON DELETE CASCADE,
    folder_id     INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    seen          INTEGER NOT NULL,
    flagged       INTEGER NOT NULL,
    -- Moved to a folder that already holds this message, where the row `twin`
    -- stands for it. Kept only until the move has been replayed.
    hidden        INTEGER NOT NULL DEFAULT 0,
    twin          INTEGER,
    srv_folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
    -- NULL after a move until the server tells the new UID.
    uid           INTEGER,
    srv_seen      INTEGER NOT NULL,
    srv_flagged   INTEGER NOT NULL,
    moved_at      INTEGER,
    -- Where it was before the last move made here, so that can be undone.
    moved_from  INTEGER REFERENCES folders(id) ON DELETE SET NULL
);
CREATE UNIQUE INDEX messages_uid ON messages (srv_folder_id, uid);
CREATE INDEX messages_folder ON messages (folder_id, hidden, seen);
CREATE INDEX messages_content ON messages (content_id);
CREATE INDEX messages_moved ON messages (moved_from) WHERE moved_from IS NOT NULL;

CREATE TABLE attachments (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    content_id INTEGER NOT NULL REFERENCES contents(id) ON DELETE CASCADE,
    filename   TEXT NOT NULL,
    mime_type  TEXT NOT NULL,
    size       INTEGER NOT NULL,
    inline     INTEGER NOT NULL,
    cid        TEXT,
    hash       TEXT NOT NULL
);
CREATE INDEX attachments_content ON attachments (content_id);
CREATE INDEX attachments_hash ON attachments (hash);

-- Files that may have lost their last reference; see files::purge.
CREATE TABLE dead_files (hash TEXT PRIMARY KEY) WITHOUT ROWID;

CREATE VIRTUAL TABLE fts USING fts5 (
    subject, sender, recipients, body, files,
    content = '', contentless_delete = 1,
    prefix = '2 3',
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER messages_deleted AFTER DELETE ON messages
WHEN NOT EXISTS (SELECT 1 FROM messages WHERE content_id = old.content_id)
BEGIN
    DELETE FROM contents WHERE id = old.content_id;
END;
CREATE TRIGGER contents_deleted AFTER DELETE ON contents
BEGIN
    DELETE FROM fts WHERE rowid = old.id;
END;
CREATE TRIGGER attachments_deleted AFTER DELETE ON attachments
BEGIN
    INSERT OR IGNORE INTO dead_files (hash) VALUES (old.hash);
END;

-- issued: handed to the sync engine at least once, so it may have reached
-- the server and must not be changed any more.
CREATE TABLE ops (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL CHECK (kind IN ('flags', 'move')),
    seen       INTEGER,
    flagged    INTEGER,
    to_folder  INTEGER REFERENCES folders(id) ON DELETE CASCADE,
    issued     INTEGER NOT NULL DEFAULT 0,
    attempts   INTEGER NOT NULL DEFAULT 0,
    retry_at   INTEGER,
    last_error TEXT
);
CREATE INDEX ops_account ON ops (account_id);
CREATE INDEX ops_folder ON ops (to_folder);
CREATE TABLE op_messages (
    op_id      INTEGER NOT NULL REFERENCES ops(id) ON DELETE CASCADE,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    PRIMARY KEY (op_id, message_id)
) WITHOUT ROWID;
CREATE INDEX op_messages_message ON op_messages (message_id);

CREATE TABLE contacts (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    email      TEXT NOT NULL,
    name       TEXT NOT NULL,
    -- Messages the user sent to this address.
    written    INTEGER NOT NULL,
    last       INTEGER NOT NULL,
    -- Lower-cased name and address, for matching.
    haystack   TEXT NOT NULL,
    PRIMARY KEY (account_id, email)
) WITHOUT ROWID;

CREATE TABLE drafts (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    recipients    TEXT NOT NULL,
    cc            TEXT NOT NULL,
    bcc           TEXT NOT NULL,
    subject       TEXT NOT NULL,
    body          TEXT NOT NULL,
    in_reply_to   INTEGER,
    -- Message-ID of the parent: finds it again when its row was replaced.
    reply_message TEXT,
    attachments   TEXT NOT NULL,
    updated_at    INTEGER NOT NULL,
    -- Sent along with every copy on the server, to know it again.
    key           TEXT NOT NULL UNIQUE,
    -- File of the message as it was downloaded, while `formatted`.
    formatted     INTEGER NOT NULL DEFAULT 0,
    original      TEXT,
    -- When to upload it. NULL: the server has this version.
    upload_at     INTEGER,
    upload_tries  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX drafts_account ON drafts (account_id);
CREATE TRIGGER drafts_deleted AFTER DELETE ON drafts WHEN old.original IS NOT NULL
BEGIN
    INSERT OR IGNORE INTO dead_files (hash) VALUES (old.original);
END;
CREATE TRIGGER drafts_changed AFTER UPDATE OF original ON drafts
WHEN old.original IS NOT NULL AND old.original IS NOT new.original
BEGIN
    INSERT OR IGNORE INTO dead_files (hash) VALUES (old.original);
END;

-- Copies of drafts on the server. A row whose draft is gone (sent, deleted or
-- replaced by a newer copy) says that the copy has to be removed there.
CREATE TABLE draft_copies (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    draft_id   INTEGER REFERENCES drafts(id) ON DELETE SET NULL,
    -- Both NULL while it is not known where the copy is.
    folder_id  INTEGER REFERENCES folders(id) ON DELETE SET NULL,
    uid        INTEGER,
    message_id TEXT NOT NULL,
    size       INTEGER NOT NULL,
    -- drafts.updated_at of the text in it, for copies made here.
    version    INTEGER,
    -- 0: sent to the server, which has not said that it arrived.
    confirmed  INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    -- When to try again to remove it.
    retry_at   INTEGER
);
CREATE UNIQUE INDEX draft_copies_uid ON draft_copies (folder_id, uid);
CREATE INDEX draft_copies_draft ON draft_copies (draft_id);
CREATE INDEX draft_copies_account ON draft_copies (account_id);

CREATE TABLE outbox (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    draft_id   INTEGER NOT NULL UNIQUE REFERENCES drafts(id) ON DELETE CASCADE,
    state      TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'sending', 'failed')),
    send_at    INTEGER NOT NULL,
    attempts   INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    claimed_at INTEGER,
    claimed_by TEXT
);

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
