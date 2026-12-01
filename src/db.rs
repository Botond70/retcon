//! Persistence (SQLite). Entry history is append-only: there is no function here that
//! updates or deletes a version, and the database rejects it with a trigger anyway.

use argon2::{
    Argon2, PasswordHasher,
    password_hash::{SaltString, rand_core::OsRng},
};
use sqlx::{FromRow, SqliteConnection, SqlitePool};

use crate::{
    clock::now_ms,
    domain::{EntryContent, Kind, Relationship, Role},
    http::{auth::User, precondition::Verified, problem::ApiError},
};

pub type Result<T> = std::result::Result<T, ApiError>;

// ---------------------------------------------------------------- users

const DEMO_USERS: [(&str, &str, &str, &str); 4] = [
    ("gm_alice", "Alice", "gm", "alice-pass"),
    ("gm_carol", "Carol", "gm", "carol-pass"),
    ("player_bob", "Bob", "player", "bob-pass"),
    ("admin", "Administrator", "admin", "admin-pass"),
];

pub async fn seed_users(db: &SqlitePool) -> Result<()> {
    for (username, display, role, password) in DEMO_USERS {
        let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM users WHERE username = ?")
            .bind(username)
            .fetch_optional(db)
            .await?;
        if exists.is_some() {
            continue;
        }
        let salt = SaltString::generate(&mut OsRng);
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| ApiError::Internal(e.to_string()))?
            .to_string();
        sqlx::query("INSERT INTO users (username, display_name, role, password_hash) VALUES (?, ?, ?, ?)")
            .bind(username)
            .bind(display)
            .bind(role)
            .bind(hash)
            .execute(db)
            .await?;
        tracing::info!("seeded demo user {username}");
    }
    Ok(())
}

#[derive(Debug, Clone, FromRow)]
pub struct UserRow {
    pub username: String,
    pub display_name: String,
    pub role: String,
}

pub async fn find_user_with_hash(db: &SqlitePool, username: &str) -> Result<Option<(User, String)>> {
    let row: Option<(i64, String, String, String)> =
        sqlx::query_as("SELECT id, username, role, password_hash FROM users WHERE username = ?")
            .bind(username)
            .fetch_optional(db)
            .await?;
    Ok(row.map(|(id, username, role, hash)| {
        (User { id, username, role: Role::parse(&role).unwrap_or(Role::Player) }, hash)
    }))
}

pub async fn list_users(db: &SqlitePool) -> Result<Vec<UserRow>> {
    Ok(sqlx::query_as("SELECT username, display_name, role FROM users ORDER BY username")
        .fetch_all(db)
        .await?)
}

pub async fn get_user(db: &SqlitePool, username: &str) -> Result<Option<UserRow>> {
    Ok(sqlx::query_as("SELECT username, display_name, role FROM users WHERE username = ?")
        .bind(username)
        .fetch_optional(db)
        .await?)
}

// ---------------------------------------------------------------- worlds

#[derive(Debug, Clone, FromRow)]
pub struct World {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub owner_id: i64,
    pub owner: String,
    pub parent_world_id: Option<i64>,
    pub forked_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

const WORLD_SELECT: &str = "SELECT w.id, w.name, w.description, w.owner_id, u.username AS owner, \
     w.parent_world_id, w.forked_at, w.created_at, w.updated_at \
     FROM worlds w JOIN users u ON u.id = w.owner_id";

pub async fn get_world(db: &SqlitePool, id: i64) -> Result<Option<World>> {
    Ok(sqlx::query_as(&format!("{WORLD_SELECT} WHERE w.id = ?"))
        .bind(id)
        .fetch_optional(db)
        .await?)
}

pub async fn list_worlds(
    db: &SqlitePool,
    owner: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<World>, i64)> {
    let worlds = sqlx::query_as(&format!(
        "{WORLD_SELECT} WHERE (?1 IS NULL OR u.username = ?1) ORDER BY w.id LIMIT ?2 OFFSET ?3"
    ))
    .bind(owner)
    .bind(limit)
    .bind(offset)
    .fetch_all(db)
    .await?;
    let total = sqlx::query_scalar(
        "SELECT COUNT(*) FROM worlds w JOIN users u ON u.id = w.owner_id WHERE (?1 IS NULL OR u.username = ?1)",
    )
    .bind(owner)
    .fetch_one(db)
    .await?;
    Ok((worlds, total))
}

pub async fn list_forks(db: &SqlitePool, parent: i64) -> Result<Vec<World>> {
    Ok(sqlx::query_as(&format!("{WORLD_SELECT} WHERE w.parent_world_id = ? ORDER BY w.id"))
        .bind(parent)
        .fetch_all(db)
        .await?)
}

pub async fn insert_world(
    conn: &mut SqliteConnection,
    name: &str,
    description: &str,
    owner_id: i64,
    parent: Option<(i64, i64)>,
) -> Result<i64> {
    let now = now_ms();
    let id = sqlx::query(
        "INSERT INTO worlds (name, description, owner_id, parent_world_id, forked_at, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(name)
    .bind(description)
    .bind(owner_id)
    .bind(parent.map(|p| p.0))
    .bind(parent.map(|p| p.1))
    .bind(now)
    .bind(now)
    .execute(conn)
    .await?
    .last_insert_rowid();
    Ok(id)
}

/// Compare-and-swap on `updated_at`, so a writer that raced past the If-Match check
/// still cannot overwrite a change it has not seen.
pub async fn update_world(
    db: &SqlitePool,
    prev: &World,
    name: &str,
    description: &str,
    _: Verified,
) -> Result<()> {
    let updated = sqlx::query(
        "UPDATE worlds SET name = ?, description = ?, updated_at = ? WHERE id = ? AND updated_at = ?",
    )
    .bind(name)
    .bind(description)
    .bind(now_ms().max(prev.updated_at + 1))
    .bind(prev.id)
    .bind(prev.updated_at)
    .execute(db)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(ApiError::PreconditionFailed { current_etag: "(changed concurrently)".into() });
    }
    Ok(())
}

// ---------------------------------------------------------------- entries

/// One version of an entry, together with the entry's identity.
#[derive(Debug, Clone)]
pub struct EntryVersion {
    pub entry_id: i64,
    pub world_id: i64,
    pub seq: i64,
    pub created_at: i64,
    pub author: String,
    pub deleted: bool,
    pub content: EntryContent,
    /// (world, entry) this entry was copied from when its world was forked.
    pub forked_from: Option<(i64, i64)>,
}

#[derive(FromRow)]
struct VersionRow {
    entry_id: i64,
    world_id: i64,
    seq: i64,
    created_at: i64,
    author: String,
    deleted: bool,
    kind: String,
    name: String,
    summary: String,
    body: String,
    secret: bool,
    relationships: String,
    forked_from_entry_id: Option<i64>,
    forked_from_world_id: Option<i64>,
}

impl From<VersionRow> for EntryVersion {
    fn from(r: VersionRow) -> Self {
        let relationships: Vec<Relationship> =
            serde_json::from_str(&r.relationships).unwrap_or_default();
        EntryVersion {
            entry_id: r.entry_id,
            world_id: r.world_id,
            seq: r.seq,
            created_at: r.created_at,
            author: r.author,
            deleted: r.deleted,
            content: EntryContent {
                kind: Kind::parse(&r.kind).unwrap_or(Kind::Lore),
                name: r.name,
                summary: r.summary,
                body: r.body,
                secret: r.secret,
                relationships,
            },
            forked_from: r.forked_from_world_id.zip(r.forked_from_entry_id),
        }
    }
}

const VERSION_SELECT: &str = "SELECT v.entry_id, e.world_id, v.seq, v.created_at, u.username AS author, \
     v.deleted, v.kind, v.name, v.summary, v.body, v.secret, v.relationships, \
     e.forked_from_entry_id, fe.world_id AS forked_from_world_id \
     FROM entry_versions v \
     JOIN entries e ON e.id = v.entry_id \
     JOIN users u ON u.id = v.author_id \
     LEFT JOIN entries fe ON fe.id = e.forked_from_entry_id";

/// The world an entry belongs to, if the entry exists.
pub async fn entry_world(db: &SqlitePool, entry_id: i64) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar("SELECT world_id FROM entries WHERE id = ?")
        .bind(entry_id)
        .fetch_optional(db)
        .await?)
}

/// The version that was current at `at` (the latest one written at or before it).
pub async fn state_at(db: &SqlitePool, entry_id: i64, at: i64) -> Result<Option<EntryVersion>> {
    let row: Option<VersionRow> = sqlx::query_as(&format!(
        "{VERSION_SELECT} WHERE v.entry_id = ? AND v.created_at <= ? ORDER BY v.seq DESC LIMIT 1"
    ))
    .bind(entry_id)
    .bind(at)
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

pub async fn latest(db: &SqlitePool, entry_id: i64) -> Result<Option<EntryVersion>> {
    state_at(db, entry_id, i64::MAX).await
}

pub async fn version(db: &SqlitePool, entry_id: i64, seq: i64) -> Result<Option<EntryVersion>> {
    let row: Option<VersionRow> =
        sqlx::query_as(&format!("{VERSION_SELECT} WHERE v.entry_id = ? AND v.seq = ?"))
            .bind(entry_id)
            .bind(seq)
            .fetch_optional(db)
            .await?;
    Ok(row.map(Into::into))
}

pub async fn versions(db: &SqlitePool, entry_id: i64) -> Result<Vec<EntryVersion>> {
    let rows: Vec<VersionRow> =
        sqlx::query_as(&format!("{VERSION_SELECT} WHERE v.entry_id = ? ORDER BY v.seq"))
            .bind(entry_id)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

pub async fn latest_seq(db: &SqlitePool, entry_id: i64) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) FROM entry_versions WHERE entry_id = ?")
        .bind(entry_id)
        .fetch_one(db)
        .await?)
}

pub struct EntryFilter<'a> {
    pub at: i64,
    pub kind: Option<&'a str>,
    pub include_secret: bool,
}

/// Entries of a world as they were at `filter.at` (deleted ones left out).
pub async fn list_entries(
    db: &SqlitePool,
    world_id: i64,
    filter: &EntryFilter<'_>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<EntryVersion>, i64)> {
    const WHERE: &str = "WHERE e.world_id = ?1 \
          AND v.seq = (SELECT MAX(v2.seq) FROM entry_versions v2 \
                       WHERE v2.entry_id = e.id AND v2.created_at <= ?2) \
          AND v.deleted = 0 \
          AND (?3 OR v.secret = 0) \
          AND (?4 IS NULL OR v.kind = ?4)";
    let rows: Vec<VersionRow> =
        sqlx::query_as(&format!("{VERSION_SELECT} {WHERE} ORDER BY e.id LIMIT ?5 OFFSET ?6"))
            .bind(world_id)
            .bind(filter.at)
            .bind(filter.include_secret)
            .bind(filter.kind)
            .bind(limit)
            .bind(offset)
            .fetch_all(db)
            .await?;
    let total: i64 = sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM entry_versions v JOIN entries e ON e.id = v.entry_id {WHERE}"
    ))
    .bind(world_id)
    .bind(filter.at)
    .bind(filter.include_secret)
    .bind(filter.kind)
    .fetch_one(db)
    .await?;
    Ok((rows.into_iter().map(Into::into).collect(), total))
}

/// Relationship targets that are not live entries of the world right now.
pub async fn missing_targets(db: &SqlitePool, world_id: i64, targets: &[i64]) -> Result<Vec<i64>> {
    let mut missing = Vec::new();
    for &t in targets {
        match latest(db, t).await? {
            Some(v) if v.world_id == world_id && !v.deleted => {}
            _ => missing.push(t),
        }
    }
    Ok(missing)
}

async fn insert_version(
    conn: &mut SqliteConnection,
    entry_id: i64,
    seq: i64,
    created_at: i64,
    author_id: i64,
    deleted: bool,
    c: &EntryContent,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO entry_versions \
         (entry_id, seq, created_at, author_id, deleted, kind, name, summary, body, secret, relationships) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(entry_id)
    .bind(seq)
    .bind(created_at)
    .bind(author_id)
    .bind(deleted)
    .bind(c.kind.as_str())
    .bind(&c.name)
    .bind(&c.summary)
    .bind(&c.body)
    .bind(c.secret)
    .bind(serde_json::to_string(&c.relationships).expect("relationships serialize"))
    .execute(conn)
    .await?;
    Ok(())
}

/// Creates an entry with its first version. Returns the entry id.
pub async fn insert_entry(
    conn: &mut SqliteConnection,
    world_id: i64,
    author_id: i64,
    content: &EntryContent,
    forked_from: Option<i64>,
) -> Result<i64> {
    let now = now_ms();
    let id = sqlx::query(
        "INSERT INTO entries (world_id, created_at, created_by, forked_from_entry_id) VALUES (?, ?, ?, ?)",
    )
    .bind(world_id)
    .bind(now)
    .bind(author_id)
    .bind(forked_from)
    .execute(&mut *conn)
    .await?
    .last_insert_rowid();
    insert_version(conn, id, 1, now, author_id, false, content).await?;
    Ok(id)
}

/// Appends a version after `prev`. If another writer appended first, the primary key
/// on (entry_id, seq) makes this fail, and the caller gets 412 — never a lost update.
pub async fn append_version(
    db: &SqlitePool,
    prev: &EntryVersion,
    author_id: i64,
    content: &EntryContent,
    deleted: bool,
    _: Verified,
) -> Result<()> {
    let mut conn = db.acquire().await?;
    let created_at = now_ms().max(prev.created_at + 1);
    match insert_version(&mut conn, prev.entry_id, prev.seq + 1, created_at, author_id, deleted, content).await {
        Ok(()) => Ok(()),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            Err(ApiError::PreconditionFailed { current_etag: "(changed concurrently)".into() })
        }
        Err(e) => Err(e.into()),
    }
}

/// Copies the given entry states into a new world owned by `owner_id`, re-pointing
/// relationships at the copies (relationships to entries that were not copied are dropped).
pub async fn fork_world(
    db: &SqlitePool,
    source: &World,
    owner_id: i64,
    name: &str,
    description: &str,
    at: i64,
    states: &[EntryVersion],
) -> Result<i64> {
    let mut tx = db.begin().await?;
    let world_id = insert_world(&mut tx, name, description, owner_id, Some((source.id, at))).await?;
    let mut ids = std::collections::HashMap::new();
    let now = now_ms();
    for s in states {
        let id = sqlx::query(
            "INSERT INTO entries (world_id, created_at, created_by, forked_from_entry_id) VALUES (?, ?, ?, ?)",
        )
        .bind(world_id)
        .bind(now)
        .bind(owner_id)
        .bind(s.entry_id)
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
        ids.insert(s.entry_id, id);
    }
    for s in states {
        let mut content = s.content.clone();
        content.relationships = content
            .relationships
            .into_iter()
            .filter_map(|r| ids.get(&r.target).map(|&t| Relationship { kind: r.kind, target: t }))
            .collect();
        insert_version(&mut tx, ids[&s.entry_id], 1, now, owner_id, false, &content).await?;
    }
    tx.commit().await?;
    Ok(world_id)
}

// ---------------------------------------------------------------- sessions

#[derive(Debug, Clone, FromRow)]
pub struct Session {
    pub id: i64,
    pub title: String,
    pub notes: String,
    pub recorded_at: i64,
    pub created_by: String,
}

const SESSION_SELECT: &str = "SELECT s.id, s.title, s.notes, s.recorded_at, u.username AS created_by \
     FROM sessions s JOIN users u ON u.id = s.created_by";

pub async fn list_sessions(db: &SqlitePool, world_id: i64) -> Result<Vec<Session>> {
    Ok(sqlx::query_as(&format!(
        "{SESSION_SELECT} WHERE s.world_id = ? ORDER BY s.recorded_at, s.id"
    ))
    .bind(world_id)
    .fetch_all(db)
    .await?)
}

pub async fn get_session(db: &SqlitePool, world_id: i64, id: i64) -> Result<Option<Session>> {
    Ok(sqlx::query_as(&format!("{SESSION_SELECT} WHERE s.world_id = ? AND s.id = ?"))
        .bind(world_id)
        .bind(id)
        .fetch_optional(db)
        .await?)
}

pub async fn insert_session(
    db: &SqlitePool,
    world_id: i64,
    title: &str,
    notes: &str,
    recorded_at: i64,
    user_id: i64,
) -> Result<i64> {
    Ok(sqlx::query(
        "INSERT INTO sessions (world_id, title, notes, recorded_at, created_at, created_by) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(world_id)
    .bind(title)
    .bind(notes)
    .bind(recorded_at)
    .bind(now_ms())
    .bind(user_id)
    .execute(db)
    .await?
    .last_insert_rowid())
}

pub async fn delete_session(db: &SqlitePool, id: i64) -> Result<()> {
    sqlx::query("DELETE FROM sessions WHERE id = ?").bind(id).execute(db).await?;
    Ok(())
}
