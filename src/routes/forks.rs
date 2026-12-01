//! `/worlds/{w}/forks` — alternate timelines branched off a world.

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderName, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use super::{cache_current, can_manage, load_world, parse_json, uri, worlds};
use crate::{
    AppState, clock,
    db::{self, EntryFilter},
    domain::WorldContent,
    http::{
        auth::{Authenticated, MaybeUser},
        hal::{Hal, Link, Rel},
        negotiate::{Fmt, JSON_BODY, require_content_type},
        problem::ApiError,
        rep::Rep,
    },
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewFork {
    name: String,
    #[serde(default)]
    description: String,
    /// Branch off at this moment (RFC 3339)…
    at: Option<String>,
    /// …or at the moment of this session of the source world. Default: now.
    session: Option<i64>,
}

pub async fn list(
    State(st): State<AppState>,
    Path(w): Path<i64>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
) -> Result<Response, ApiError> {
    let world = load_world(&st.db, w).await?;
    let forks = db::list_forks(&st.db, w).await?;
    let hal = Hal::new(uri::forks(w))
        .prop("count", forks.len())
        .link(Rel::Up, Link::new(uri::world(w)).title(&world.name))
        .links(Rel::Item, forks.iter().map(|f| Link::new(uri::world(f.id)).title(&f.name)).collect())
        .embed("worlds", forks.iter().map(worlds::world_summary).collect());
    Ok(Rep::hal(&hal, fmt).cache(cache_current(user.as_ref())).into_response())
}

/// Anyone who is signed in may fork — players included. They get a copy of the canon
/// *they can see*: secrets stay with the original game master.
pub async fn create(
    State(st): State<AppState>,
    Path(w): Path<i64>,
    Fmt(fmt): Fmt,
    Authenticated(user): Authenticated,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let source = load_world(&st.db, w).await?;
    require_content_type(&headers, &[JSON_BODY], JSON_BODY, HeaderName::from_static("accept-post"))?;
    let new: NewFork = serde_json::from_value(parse_json(&body)?)
        .map_err(|e| ApiError::Unprocessable(format!("Invalid fork: {e}.")))?;
    let content = WorldContent::from_json(serde_json::json!({ "name": new.name, "description": new.description }))?;

    let now = clock::now_ms();
    let at = match (new.at, new.session) {
        (Some(_), Some(_)) => {
            return Err(ApiError::Unprocessable("Give either `at` or `session`, not both.".into()));
        }
        (Some(raw), None) => clock::parse_rfc3339(&raw)
            .ok_or_else(|| ApiError::Unprocessable("`at` must be an RFC 3339 date-time.".into()))?,
        (None, Some(s)) => {
            db::get_session(&st.db, w, s)
                .await?
                .ok_or_else(|| ApiError::Unprocessable(format!("World {w} has no session {s}.")))?
                .recorded_at
        }
        (None, None) => now,
    };
    if at > now {
        return Err(ApiError::Unprocessable("Cannot fork from the future.".into()));
    }
    if at < source.created_at {
        return Err(ApiError::Unprocessable("The world did not exist yet at that moment.".into()));
    }

    let filter = EntryFilter { at, kind: None, include_secret: can_manage(Some(&user), &source) };
    let (states, _) = db::list_entries(&st.db, w, &filter, i64::MAX, 0).await?;
    let id = db::fork_world(&st.db, &source, user.id, &content.name, &content.description, at, &states).await?;

    let fork = load_world(&st.db, id).await?;
    Ok(worlds::world_rep(&fork, Some(&user), fmt)
        .status(StatusCode::CREATED)
        .header(header::LOCATION, uri::world(id))
        .header(header::CONTENT_LOCATION, uri::world(id))
        .into_response())
}
