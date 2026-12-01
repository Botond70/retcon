//! `/worlds/{w}/sessions`, `/worlds/{w}/sessions/{s}` — named moments in a world's
//! history. Each one links (`memento`) to the canon exactly as it was at that moment.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderName, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use super::{cache_current, can_manage, load_world, parse_json, require_manage, uri};
use crate::{
    AppState, clock,
    db::{self, Session, World},
    http::{
        auth::{Authenticated, MaybeUser, User},
        hal::{Hal, Link, Rel},
        negotiate::{Fmt, JSON_BODY, require_content_type},
        problem::ApiError,
        rep::Rep,
    },
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct NewSession {
    title: String,
    #[serde(default)]
    notes: String,
    /// Defaults to now. May be in the past (to record a session after the fact).
    recorded_at: Option<String>,
}

fn session_hal(world: &World, s: &Session, user: Option<&User>) -> Hal {
    let w = world.id;
    Hal::new(uri::session(w, s.id))
        .prop("id", s.id)
        .prop("title", &s.title)
        .prop("notes", &s.notes)
        .prop("recordedAt", clock::rfc3339(s.recorded_at))
        .prop("recordedBy", &s.created_by)
        .link(Rel::Collection, uri::sessions(w))
        .link(Rel::Up, Link::new(uri::world(w)).title(&world.name))
        .link(Rel::Author, uri::user(&s.created_by))
        .link(
            Rel::Memento,
            Link::new(uri::at(&uri::entries(w), s.recorded_at)).title("The canon as of this session"),
        )
        .link_if(can_manage(user, world), Rel::Edit, uri::session(w, s.id))
}

pub async fn list(
    State(st): State<AppState>,
    Path(w): Path<i64>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
) -> Result<Response, ApiError> {
    let world = load_world(&st.db, w).await?;
    let user = user.as_ref();
    let sessions = db::list_sessions(&st.db, w).await?;
    let hal = Hal::new(uri::sessions(w))
        .prop("count", sessions.len())
        .link(Rel::Up, Link::new(uri::world(w)).title(&world.name))
        .links(Rel::Item, sessions.iter().map(|s| Link::new(uri::session(w, s.id)).title(&s.title)).collect())
        .embed("sessions", sessions.iter().map(|s| session_hal(&world, s, user)).collect());
    Ok(Rep::hal(&hal, fmt).cache(cache_current(user)).into_response())
}

pub async fn create(
    State(st): State<AppState>,
    Path(w): Path<i64>,
    Fmt(fmt): Fmt,
    Authenticated(user): Authenticated,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let world = load_world(&st.db, w).await?;
    require_manage(Some(&user), &world)?;
    require_content_type(&headers, &[JSON_BODY], JSON_BODY, HeaderName::from_static("accept-post"))?;
    let new: NewSession = serde_json::from_value(parse_json(&body)?)
        .map_err(|e| ApiError::Unprocessable(format!("Invalid session: {e}.")))?;
    if new.title.trim().is_empty() || new.title.chars().count() > 200 {
        return Err(ApiError::Unprocessable("`title` must be 1–200 characters.".into()));
    }
    let now = clock::now_ms();
    let recorded_at = match new.recorded_at {
        None => now,
        Some(raw) => clock::parse_rfc3339(&raw)
            .ok_or_else(|| ApiError::Unprocessable("`recordedAt` must be an RFC 3339 date-time.".into()))?,
    };
    if recorded_at > now {
        return Err(ApiError::Unprocessable("`recordedAt` cannot be in the future.".into()));
    }
    let id = db::insert_session(&st.db, w, new.title.trim(), &new.notes, recorded_at, user.id).await?;
    let s = db::get_session(&st.db, w, id).await?.ok_or_else(|| ApiError::Internal("session vanished".into()))?;
    Ok(Rep::hal(&session_hal(&world, &s, Some(&user)), fmt)
        .status(StatusCode::CREATED)
        .cache(cache_current(Some(&user)))
        .header(header::LOCATION, uri::session(w, id))
        .header(header::CONTENT_LOCATION, uri::session(w, id))
        .into_response())
}

async fn load_session(st: &AppState, w: i64, s: i64) -> Result<Session, ApiError> {
    db::get_session(&st.db, w, s)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("World {w} has no session {s}.")))
}

pub async fn get(
    State(st): State<AppState>,
    Path((w, s)): Path<(i64, i64)>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
) -> Result<Response, ApiError> {
    let world = load_world(&st.db, w).await?;
    let session = load_session(&st, w, s).await?;
    let user = user.as_ref();
    Ok(Rep::hal(&session_hal(&world, &session, user), fmt).cache(cache_current(user)).into_response())
}

pub async fn delete(
    State(st): State<AppState>,
    Path((w, s)): Path<(i64, i64)>,
    Authenticated(user): Authenticated,
) -> Result<Response, ApiError> {
    let world = load_world(&st.db, w).await?;
    load_session(&st, w, s).await?;
    require_manage(Some(&user), &world)?;
    db::delete_session(&st.db, s).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
