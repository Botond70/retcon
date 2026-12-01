//! `/worlds`, `/worlds/{w}` — campaigns and settings.

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{Paging, Params, cache_current, can_create_world, can_manage, load_world, parse_json, require_manage, uri};
use crate::{
    AppState, clock,
    db::{self, World},
    domain::{WorldContent, merge_patch},
    http::{
        auth::{Authenticated, MaybeUser, User},
        hal::{Hal, Link, Rel},
        negotiate::{Fmt, Format, JSON_BODY, MERGE_PATCH, require_content_type},
        precondition::Preconditions,
        problem::ApiError,
        rep::Rep,
    },
};

pub fn world_summary(w: &World) -> Hal {
    let mut hal = Hal::new(uri::world(w.id))
        .prop("id", w.id)
        .prop("name", &w.name)
        .prop("owner", &w.owner)
        .link(Rel::Author, uri::user(&w.owner));
    if let Some(parent) = w.parent_world_id {
        hal = hal.prop("forkedFrom", parent).link(Rel::Via, uri::world(parent));
    }
    hal
}

pub fn world_hal(w: &World, user: Option<&User>) -> Hal {
    let mut hal = Hal::new(uri::world(w.id))
        .prop("id", w.id)
        .prop("name", &w.name)
        .prop("description", &w.description)
        .prop("owner", &w.owner)
        .prop("createdAt", clock::rfc3339(w.created_at))
        .prop("updatedAt", clock::rfc3339(w.updated_at))
        .link(Rel::Collection, uri::worlds())
        .link(Rel::Author, Link::new(uri::user(&w.owner)).title("Game master"))
        .link(Rel::Rc("entries"), Link::new(uri::entries(w.id)).title("The canon"))
        .link(Rel::Rc("sessions"), Link::new(uri::sessions(w.id)).title("Recorded sessions"))
        .link(Rel::Rc("forks"), Link::new(uri::forks(w.id)).title("Alternate timelines"))
        .link_if(can_manage(user, w), Rel::Edit, uri::world(w.id));
    if let (Some(parent), Some(at)) = (w.parent_world_id, w.forked_at) {
        hal = hal
            .prop("forkedFrom", parent)
            .prop("forkedAt", clock::rfc3339(at))
            .link(Rel::Via, Link::new(uri::world(parent)).title("The timeline this one branched off"))
            .link(
                Rel::Rc("fork-point"),
                Link::new(uri::at(&uri::entries(parent), at)).title("The canon at the moment of the fork"),
            );
    }
    hal
}

pub fn world_rep(w: &World, user: Option<&User>, fmt: Format) -> Rep {
    Rep::hal(&world_hal(w, user), fmt)
        .cache(cache_current(user))
        .header(header::LAST_MODIFIED, clock::http_date(w.updated_at))
}

pub async fn list(
    State(st): State<AppState>,
    Query(q): Query<Params>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
) -> Result<Response, ApiError> {
    let paging = Paging::from_params(&q)?;
    let owner = q.get("owner").map(String::as_str);
    let (worlds, total) = db::list_worlds(&st.db, owner, paging.size, paging.offset()).await?;
    let keep: Vec<(&str, String)> = owner.map(|o| ("owner", o.to_owned())).into_iter().collect();
    let hal = paging
        .decorate(Hal::anonymous(), &uri::worlds(), &keep, total)
        .link(Rel::Up, "/")
        .links(Rel::Item, worlds.iter().map(|w| Link::new(uri::world(w.id)).title(&w.name)).collect())
        .embed("worlds", worlds.iter().map(world_summary).collect());
    Ok(Rep::hal(&hal, fmt).cache(cache_current(user.as_ref())).into_response())
}

pub async fn create(
    State(st): State<AppState>,
    Fmt(fmt): Fmt,
    Authenticated(user): Authenticated,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    if !can_create_world(&user) {
        return Err(ApiError::Forbidden(
            "Players cannot start new worlds. Fork an existing one to explore an alternate timeline.".into(),
        ));
    }
    require_content_type(&headers, &[JSON_BODY], JSON_BODY, header::HeaderName::from_static("accept-post"))?;
    let content = WorldContent::from_json(parse_json(&body)?)?;
    let mut conn = st.db.acquire().await?;
    let id = db::insert_world(&mut conn, &content.name, &content.description, user.id, None).await?;
    drop(conn);
    let world = load_world(&st.db, id).await?;
    Ok(world_rep(&world, Some(&user), fmt)
        .status(StatusCode::CREATED)
        .header(header::LOCATION, uri::world(id))
        .header(header::CONTENT_LOCATION, uri::world(id))
        .into_response())
}

pub async fn get(
    State(st): State<AppState>,
    Path(w): Path<i64>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
) -> Result<Response, ApiError> {
    let world = load_world(&st.db, w).await?;
    Ok(world_rep(&world, user.as_ref(), fmt).into_response())
}

pub async fn patch(
    State(st): State<AppState>,
    Path(w): Path<i64>,
    Fmt(fmt): Fmt,
    Authenticated(user): Authenticated,
    pre: Preconditions,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let world = load_world(&st.db, w).await?;
    require_manage(Some(&user), &world)?;
    require_content_type(&headers, &[MERGE_PATCH], MERGE_PATCH, header::HeaderName::from_static("accept-patch"))?;
    let verified = pre.verify(&world_rep(&world, Some(&user), fmt).etag())?;

    let mut doc = json!({ "name": world.name, "description": world.description });
    merge_patch(&mut doc, &parse_json(&body)?);
    let content = WorldContent::from_json(doc)?;
    db::update_world(&st.db, &world, &content.name, &content.description, verified).await?;

    let world = load_world(&st.db, w).await?;
    Ok(world_rep(&world, Some(&user), fmt).into_response())
}
