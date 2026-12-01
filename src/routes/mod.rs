//! Resources. Each module handles one family of URIs; this module wires them together
//! and holds what they share (URI building, paging, time parameters, permissions).

pub mod docs;
pub mod entries;
pub mod forks;
pub mod root;
pub mod sessions;
pub mod users;
pub mod versions;
pub mod worlds;

use std::collections::HashMap;

use axum::{
    Router,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
    routing::{MethodRouter, get},
};

use crate::{
    AppState, clock,
    db::{self, EntryVersion, World},
    domain::Role,
    http::{
        auth::User,
        hal::{Hal, Link, Rel},
        negotiate::{JSON_BODY, MERGE_PATCH},
        problem::ApiError,
    },
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(root::get).merge(options("GET, HEAD, OPTIONS", None, None)))
        .route("/users", get(users::list).merge(options("GET, HEAD, OPTIONS", None, None)))
        .route("/users/{username}", get(users::get).merge(options("GET, HEAD, OPTIONS", None, None)))
        .route(
            "/worlds",
            get(worlds::list)
                .post(worlds::create)
                .merge(options("GET, HEAD, POST, OPTIONS", Some(JSON_BODY), None)),
        )
        .route(
            "/worlds/{w}",
            get(worlds::get)
                .patch(worlds::patch)
                .merge(options("GET, HEAD, PATCH, OPTIONS", None, Some(MERGE_PATCH))),
        )
        .route(
            "/worlds/{w}/entries",
            get(entries::list)
                .post(entries::create)
                .merge(options("GET, HEAD, POST, OPTIONS", Some(JSON_BODY), None)),
        )
        .route(
            "/worlds/{w}/entries/{e}",
            get(entries::get)
                .patch(entries::patch)
                .delete(entries::delete)
                .merge(options("GET, HEAD, PATCH, DELETE, OPTIONS", None, Some(MERGE_PATCH))),
        )
        .route(
            "/worlds/{w}/entries/{e}/relationships",
            get(entries::relationships).merge(options("GET, HEAD, OPTIONS", None, None)),
        )
        .route(
            "/worlds/{w}/entries/{e}/versions",
            get(versions::timemap).merge(options("GET, HEAD, OPTIONS", None, None)),
        )
        .route(
            "/worlds/{w}/entries/{e}/versions/{n}",
            get(versions::memento).merge(options("GET, HEAD, OPTIONS", None, None)),
        )
        .route(
            "/worlds/{w}/sessions",
            get(sessions::list)
                .post(sessions::create)
                .merge(options("GET, HEAD, POST, OPTIONS", Some(JSON_BODY), None)),
        )
        .route(
            "/worlds/{w}/sessions/{s}",
            get(sessions::get)
                .delete(sessions::delete)
                .merge(options("GET, HEAD, DELETE, OPTIONS", None, None)),
        )
        .route(
            "/worlds/{w}/forks",
            get(forks::list)
                .post(forks::create)
                .merge(options("GET, HEAD, POST, OPTIONS", Some(JSON_BODY), None)),
        )
        .merge(docs::router())
        .fallback(|| async { ApiError::NotFound("There is no resource at this URI. Start at /.".into()) })
}

/// `OPTIONS` handler: 204 with `Allow`, and `Accept-Post` / `Accept-Patch` where relevant.
pub fn options(
    allow: &'static str,
    accept_post: Option<&'static str>,
    accept_patch: Option<&'static str>,
) -> MethodRouter<AppState> {
    axum::routing::options(move || async move {
        let mut h = HeaderMap::new();
        h.insert(header::ALLOW, HeaderValue::from_static(allow));
        if let Some(p) = accept_post {
            h.insert("accept-post", HeaderValue::from_static(p));
        }
        if let Some(p) = accept_patch {
            h.insert("accept-patch", HeaderValue::from_static(p));
        }
        (StatusCode::NO_CONTENT, h).into_response()
    })
}

// ---------------------------------------------------------------- URIs

pub mod uri {
    use crate::clock;

    pub fn worlds() -> String {
        "/worlds".into()
    }
    pub fn world(w: i64) -> String {
        format!("/worlds/{w}")
    }
    pub fn entries(w: i64) -> String {
        format!("/worlds/{w}/entries")
    }
    pub fn entry(w: i64, e: i64) -> String {
        format!("/worlds/{w}/entries/{e}")
    }
    pub fn relationships(w: i64, e: i64) -> String {
        format!("/worlds/{w}/entries/{e}/relationships")
    }
    pub fn versions(w: i64, e: i64) -> String {
        format!("/worlds/{w}/entries/{e}/versions")
    }
    pub fn version(w: i64, e: i64, n: i64) -> String {
        format!("/worlds/{w}/entries/{e}/versions/{n}")
    }
    pub fn sessions(w: i64) -> String {
        format!("/worlds/{w}/sessions")
    }
    pub fn session(w: i64, s: i64) -> String {
        format!("/worlds/{w}/sessions/{s}")
    }
    pub fn forks(w: i64) -> String {
        format!("/worlds/{w}/forks")
    }
    pub fn users() -> String {
        "/users".into()
    }
    pub fn user(name: &str) -> String {
        format!("/users/{}", encode(name))
    }

    /// Pins a URI to a moment in time: the URI-carried form of `Accept-Datetime`.
    pub fn at(uri: &str, at: i64) -> String {
        with_query(uri, &[("at", clock::rfc3339(at))])
    }

    pub fn with_query(uri: &str, params: &[(&str, String)]) -> String {
        let mut s = uri.to_owned();
        for (k, v) in params {
            s.push(if s.contains('?') { '&' } else { '?' });
            s.push_str(k);
            s.push('=');
            s.push_str(&encode(v));
        }
        s
    }

    pub fn encode(v: &str) -> String {
        let mut out = String::new();
        for b in v.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b':' => {
                    out.push(b as char)
                }
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }
}

// ---------------------------------------------------------------- query parameters

pub type Params = HashMap<String, String>;

/// `?at=` — an RFC 3339 instant, not in the future.
pub fn param_at(q: &Params) -> Result<Option<i64>, ApiError> {
    let Some(raw) = q.get("at") else { return Ok(None) };
    let at = clock::parse_rfc3339(raw).ok_or_else(|| {
        ApiError::BadRequest(format!("`at` must be an RFC 3339 date-time, e.g. 2026-10-01T18:00:00Z (got `{raw}`)."))
    })?;
    if at > clock::now_ms() + 1000 {
        return Err(ApiError::BadRequest("`at` cannot be in the future: canon has not happened yet.".into()));
    }
    Ok(Some(at))
}

/// `Accept-Datetime` (RFC 7089).
pub fn accept_datetime(headers: &HeaderMap) -> Result<Option<i64>, ApiError> {
    let Some(v) = headers.get("accept-datetime") else { return Ok(None) };
    let raw = v.to_str().unwrap_or_default();
    clock::parse_http_date_end_of_second(raw).map(Some).ok_or_else(|| {
        ApiError::BadRequest(format!(
            "Accept-Datetime must be an HTTP date, e.g. `Thu, 01 Oct 2026 18:00:00 GMT` (got `{raw}`)."
        ))
    })
}

pub struct Paging {
    pub page: i64,
    pub size: i64,
}

impl Paging {
    pub fn from_params(q: &Params) -> Result<Self, ApiError> {
        let num = |k: &str, default: i64, max: i64| -> Result<i64, ApiError> {
            match q.get(k) {
                None => Ok(default),
                Some(v) => v
                    .parse::<i64>()
                    .ok()
                    .filter(|n| (1..=max).contains(n))
                    .ok_or_else(|| ApiError::BadRequest(format!("`{k}` must be an integer between 1 and {max}."))),
            }
        };
        Ok(Self { page: num("page", 1, i64::MAX / 1000)?, size: num("size", 20, 100)? })
    }

    pub fn offset(&self) -> i64 {
        (self.page - 1) * self.size
    }

    /// Adds `self`, `first`, `prev`, `next`, `last` and paging properties.
    pub fn decorate(&self, hal: Hal, base: &str, keep: &[(&str, String)], total: i64) -> Hal {
        let last = ((total + self.size - 1) / self.size).max(1);
        let link = |page: i64| {
            let mut params = keep.to_vec();
            params.push(("page", page.to_string()));
            params.push(("size", self.size.to_string()));
            Link::new(uri::with_query(base, &params))
        };
        hal.link(Rel::SelfLink, link(self.page))
            .link(Rel::First, link(1))
            .link_if(self.page > 1, Rel::Prev, link(self.page - 1))
            .link_if(self.page < last, Rel::Next, link(self.page + 1))
            .link(Rel::Last, link(last))
            .prop("page", self.page)
            .prop("size", self.size)
            .prop("totalItems", total)
            .prop("totalPages", last)
    }
}

// ---------------------------------------------------------------- permissions

pub fn can_manage(user: Option<&User>, world: &World) -> bool {
    user.is_some_and(|u| u.is_admin() || u.id == world.owner_id)
}

/// 401 for anonymous users, 403 for users who are known but not allowed.
pub fn require_manage(user: Option<&User>, world: &World) -> Result<(), ApiError> {
    match user {
        _ if can_manage(user, world) => Ok(()),
        None => Err(ApiError::Unauthenticated),
        Some(_) => Err(ApiError::Forbidden(format!(
            "Only the game master of “{}” ({}) or an admin can do this.",
            world.name, world.owner
        ))),
    }
}

pub fn require_visible(user: Option<&User>, world: &World, v: &EntryVersion) -> Result<(), ApiError> {
    if !v.content.secret || can_manage(user, world) {
        Ok(())
    } else if user.is_none() {
        Err(ApiError::Unauthenticated)
    } else {
        Err(ApiError::Secret)
    }
}

pub fn can_create_world(user: &User) -> bool {
    matches!(user.role, Role::Gm | Role::Admin)
}

pub async fn load_world(db: &sqlx::SqlitePool, w: i64) -> Result<World, ApiError> {
    db::get_world(db, w).await?.ok_or_else(|| ApiError::NotFound(format!("There is no world {w}.")))
}

/// Loads the world and checks that entry `e` belongs to it.
pub async fn load_entry_world(db: &sqlx::SqlitePool, w: i64, e: i64) -> Result<World, ApiError> {
    let world = load_world(db, w).await?;
    match db::entry_world(db, e).await? {
        Some(ew) if ew == w => Ok(world),
        _ => Err(ApiError::NotFound(format!("World {w} has no entry {e}."))),
    }
}

// ---------------------------------------------------------------- caching

pub fn cache_current(user: Option<&User>) -> &'static str {
    if user.is_some() { "private, no-cache" } else { "no-cache" }
}

/// For representations of the past. Only truly settled moments are immutable.
pub fn cache_past(user: Option<&User>, at: i64) -> &'static str {
    if at > clock::now_ms() - 2_000 {
        return cache_current(user);
    }
    if user.is_some() {
        "private, max-age=31536000, immutable"
    } else {
        "public, max-age=31536000, immutable"
    }
}

/// Parses a JSON request body (400 on malformed JSON).
pub fn parse_json(body: &[u8]) -> Result<serde_json::Value, ApiError> {
    serde_json::from_slice(body).map_err(|e| ApiError::BadRequest(format!("Malformed JSON: {e}.")))
}
