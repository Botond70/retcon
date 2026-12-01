-- Retcon schema. All timestamps are Unix epoch milliseconds (UTC).

CREATE TABLE users (
    id            INTEGER PRIMARY KEY,
    username      TEXT    NOT NULL UNIQUE,
    display_name  TEXT    NOT NULL,
    role          TEXT    NOT NULL CHECK (role IN ('gm', 'player', 'admin')),
    password_hash TEXT    NOT NULL
);

CREATE TABLE worlds (
    id              INTEGER PRIMARY KEY,
    name            TEXT    NOT NULL,
    description     TEXT    NOT NULL DEFAULT '',
    owner_id        INTEGER NOT NULL REFERENCES users(id),
    parent_world_id INTEGER REFERENCES worlds(id),
    forked_at       INTEGER,            -- the moment of the parent the fork was taken from
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
CREATE INDEX worlds_parent ON worlds(parent_world_id);
CREATE INDEX worlds_owner  ON worlds(owner_id);

-- Identity of an entry. Its content lives in entry_versions.
CREATE TABLE entries (
    id                   INTEGER PRIMARY KEY,
    world_id             INTEGER NOT NULL REFERENCES worlds(id),
    created_at           INTEGER NOT NULL,
    created_by           INTEGER NOT NULL REFERENCES users(id),
    forked_from_entry_id INTEGER REFERENCES entries(id)
);
CREATE INDEX entries_world ON entries(world_id);

-- Append-only history. (entry_id, seq) is unique, which also makes concurrent
-- writers that raced past the If-Match check fail instead of both winning.
CREATE TABLE entry_versions (
    entry_id      INTEGER NOT NULL REFERENCES entries(id),
    seq           INTEGER NOT NULL,
    created_at    INTEGER NOT NULL,
    author_id     INTEGER NOT NULL REFERENCES users(id),
    deleted       INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0, 1)),
    kind          TEXT    NOT NULL,
    name          TEXT    NOT NULL,
    summary       TEXT    NOT NULL DEFAULT '',
    body          TEXT    NOT NULL DEFAULT '',
    secret        INTEGER NOT NULL DEFAULT 0 CHECK (secret IN (0, 1)),
    relationships TEXT    NOT NULL DEFAULT '[]',  -- JSON array of {"type", "target"}
    PRIMARY KEY (entry_id, seq)
);
CREATE INDEX entry_versions_time ON entry_versions(entry_id, created_at);

CREATE TRIGGER entry_versions_no_update
BEFORE UPDATE ON entry_versions
BEGIN
    SELECT RAISE(ABORT, 'entry_versions is append-only: history cannot be rewritten');
END;

CREATE TRIGGER entry_versions_no_delete
BEFORE DELETE ON entry_versions
BEGIN
    SELECT RAISE(ABORT, 'entry_versions is append-only: history cannot be erased');
END;

CREATE TABLE sessions (
    id          INTEGER PRIMARY KEY,
    world_id    INTEGER NOT NULL REFERENCES worlds(id),
    title       TEXT    NOT NULL,
    notes       TEXT    NOT NULL DEFAULT '',
    recorded_at INTEGER NOT NULL,       -- the moment in canon this session marks
    created_at  INTEGER NOT NULL,
    created_by  INTEGER NOT NULL REFERENCES users(id)
);
CREATE INDEX sessions_world ON sessions(world_id);
