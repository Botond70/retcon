//! `/worlds/{w}/entries`, `/worlds/{w}/entries/{e}`, `/worlds/{w}/entries/{e}/relationships`.
//!
//! The current entry is a Memento *original resource* that is also its own *TimeGate*:
//! with `Accept-Datetime` (or `?at=`) it redirects to the memento that was current then.

use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use super::{
    Paging, Params, accept_datetime, cache_current, cache_past, can_manage, load_entry_world, load_world,
    param_at, parse_json, require_manage, require_visible, uri,
};
use crate::{
    AppState, clock,
    db::{self, EntryFilter, EntryVersion, World},
    domain::{EntryContent, Kind, merge_patch},
    http::{
        auth::{Authenticated, MaybeUser, User},
        hal::{Hal, Link, Rel},
        negotiate::{Fmt, Format, JSON_BODY, MERGE_PATCH, require_content_type},
        precondition::Preconditions,
        problem::ApiError,
        rep::Rep,
    },
};

pub const VARY_TIME: &str = "Accept, Authorization, Accept-Datetime";

/// Compact form used inside collections. `href` is the current entry or a pinned memento.
pub fn entry_summary(v: &EntryVersion, href: String) -> Hal {
    Hal::new(href)
        .prop("id", v.entry_id)
        .prop("kind", v.content.kind)
        .prop("name", &v.content.name)
        .prop("summary", &v.content.summary)
        .prop("secret", v.content.secret)
        .prop("version", v.seq)
}

fn entry_hal(world: &World, v: &EntryVersion, user: Option<&User>) -> Hal {
    let (w, e) = (world.id, v.entry_id);
    let c = &v.content;
    let mut hal = Hal::new(uri::entry(w, e))
        .prop("id", e)
        .prop("worldId", w)
        .prop("kind", c.kind)
        .prop("name", &c.name)
        .prop("summary", &c.summary)
        .prop("body", &c.body)
        .prop("secret", c.secret)
        .prop("relationships", &c.relationships)
        .prop("version", v.seq)
        .prop("updatedAt", clock::rfc3339(v.created_at))
        .prop("lastEditedBy", &v.author)
        .link(Rel::Collection, uri::entries(w))
        .link(Rel::Up, Link::new(uri::world(w)).title(&world.name))
        .link(Rel::Author, Link::new(uri::user(&v.author)).title("Last edited by"))
        .link_if(can_manage(user, world), Rel::Edit, uri::entry(w, e))
        .link(Rel::TimeGate, uri::entry(w, e))
        .link(Rel::TimeMap, uri::versions(w, e))
        .link(Rel::VersionHistory, uri::versions(w, e))
        .link(Rel::LatestVersion, uri::version(w, e, v.seq))
        .link_if(v.seq > 1, Rel::PredecessorVersion, uri::version(w, e, v.seq - 1))
        .links(
            Rel::Related,
            c.relationships
                .iter()
                .map(|r| Link::new(uri::entry(w, r.target)).name(&r.kind))
                .collect(),
        )
        .link(Rel::Rc("relationships"), uri::relationships(w, e));
    if let Some((fw, fe)) = v.forked_from {
        hal = hal.link(Rel::Via, Link::new(uri::entry(fw, fe)).title("Copied from this entry when the world was forked"));
    }
    hal
}

/// The representation of the current entry (also used to compute the ETag that
/// `If-Match` is checked against).
fn entry_rep(world: &World, v: &EntryVersion, user: Option<&User>, fmt: Format) -> Rep {
    let (w, e) = (world.id, v.entry_id);
    Rep::hal(&entry_hal(world, v, user), fmt)
        .cache(cache_current(user))
        .header(header::VARY, VARY_TIME)
        .header(header::LAST_MODIFIED, clock::http_date(v.created_at))
        .header(
            header::LINK,
            format!(
                "<{}>; rel=\"original timegate\", <{}>; rel=\"timemap\"",
                uri::entry(w, e),
                uri::versions(w, e)
            ),
        )
}

/// 302 from a TimeGate to the memento (or pinned view) for the requested moment.
pub fn timegate_redirect(location: String, original: &str, timemap: Option<&str>) -> Response {
    let mut link = format!("<{original}>; rel=\"original timegate\"");
    if let Some(t) = timemap {
        link.push_str(&format!(", <{t}>; rel=\"timemap\""));
    }
    let mut res = StatusCode::FOUND.into_response();
    let h = res.headers_mut();
    for (k, v) in [
        (header::LOCATION, location),
        (header::VARY, "Accept-Datetime".to_owned()),
        (header::LINK, link),
        (header::CACHE_CONTROL, "no-cache".to_owned()),
    ] {
        if let Ok(v) = HeaderValue::from_str(&v) {
            h.insert(k, v);
        }
    }
    res
}

fn gone(v: &EntryVersion, w: i64) -> ApiError {
    ApiError::Gone(format!(
        "“{}” was deleted at {}. Its history is still available at {}.",
        v.content.name,
        clock::rfc3339(v.created_at),
        uri::versions(w, v.entry_id)
    ))
}

fn parse_kind(q: &Params) -> Result<Option<Kind>, ApiError> {
    match q.get("kind") {
        None => Ok(None),
        Some(k) => Kind::parse(k).map(Some).ok_or_else(|| {
            ApiError::BadRequest(format!(
                "`kind` must be one of: {}.",
                Kind::ALL.map(Kind::as_str).join(", ")
            ))
        }),
    }
}

async fn check_targets(st: &AppState, w: i64, targets: Vec<i64>) -> Result<(), ApiError> {
    let missing = db::missing_targets(&st.db, w, &targets).await?;
    if missing.is_empty() {
        Ok(())
    } else {
        Err(ApiError::Unprocessable(format!(
            "Relationship targets {missing:?} are not (live) entries of world {w}."
        )))
    }
}

// ---------------------------------------------------------------- handlers

pub async fn list(
    State(st): State<AppState>,
    Path(w): Path<i64>,
    Query(q): Query<Params>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let world = load_world(&st.db, w).await?;
    let paging = Paging::from_params(&q)?;
    let kind = parse_kind(&q)?;
    let at = param_at(&q)?;

    let mut keep: Vec<(&str, String)> = Vec::new();
    if let Some(k) = kind {
        keep.push(("kind", k.as_str().to_owned()));
    }
    // The collection is its own TimeGate: Accept-Datetime → the pinned (?at=) view.
    if at.is_none() {
        if let Some(t) = accept_datetime(&headers)? {
            let mut params = vec![("at", clock::rfc3339(t))];
            params.extend(keep.iter().cloned());
            params.push(("page", paging.page.to_string()));
            params.push(("size", paging.size.to_string()));
            return Ok(timegate_redirect(uri::with_query(&uri::entries(w), &params), &uri::entries(w), None));
        }
    }
    if let Some(t) = at {
        keep.insert(0, ("at", clock::rfc3339(t)));
    }

    let filter = EntryFilter {
        at: at.unwrap_or(i64::MAX),
        kind: kind.map(Kind::as_str),
        include_secret: can_manage(user.as_ref(), &world),
    };
    let (items, total) = db::list_entries(&st.db, w, &filter, paging.size, paging.offset()).await?;
    let href = |v: &EntryVersion| match at {
        Some(t) => uri::at(&uri::version(w, v.entry_id, v.seq), t),
        None => uri::entry(w, v.entry_id),
    };

    let mut hal = paging
        .decorate(Hal::anonymous(), &uri::entries(w), &keep, total)
        .link(Rel::Up, Link::new(uri::world(w)).title(&world.name))
        .links(Rel::Item, items.iter().map(|v| Link::new(href(v)).title(&v.content.name)).collect())
        .embed("entries", items.iter().map(|v| entry_summary(v, href(v))).collect());

    let user = user.as_ref();
    let rep = match at {
        Some(t) => {
            hal = hal
                .prop("at", clock::rfc3339(t))
                .link(Rel::Original, Link::new(uri::entries(w)).title("The canon today"));
            Rep::hal(&hal, fmt)
                .cache(cache_past(user, t))
                .header(HeaderName::from_static("memento-datetime"), clock::http_date(t))
                .header(header::LINK, format!("<{}>; rel=\"original timegate\"", uri::entries(w)))
        }
        None => Rep::hal(&hal, fmt)
            .cache(cache_current(user))
            .header(header::VARY, VARY_TIME)
            .header(header::LINK, format!("<{}>; rel=\"original timegate\"", uri::entries(w))),
    };
    Ok(rep.into_response())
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
    let content = EntryContent::from_json(parse_json(&body)?)?;
    check_targets(&st, w, content.relationships.iter().map(|r| r.target).collect()).await?;

    let mut conn = st.db.acquire().await?;
    let e = db::insert_entry(&mut conn, w, user.id, &content, None).await?;
    drop(conn);
    let v = db::latest(&st.db, e).await?.ok_or_else(|| ApiError::Internal("entry vanished".into()))?;
    Ok(entry_rep(&world, &v, Some(&user), fmt)
        .status(StatusCode::CREATED)
        .header(header::LOCATION, uri::entry(w, e))
        .header(header::CONTENT_LOCATION, uri::entry(w, e))
        .into_response())
}

pub async fn get(
    State(st): State<AppState>,
    Path((w, e)): Path<(i64, i64)>,
    Query(q): Query<Params>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let world = load_entry_world(&st.db, w, e).await?;
    let user = user.as_ref();

    // TimeGate: datetime negotiation, via the header or its URI-carried form.
    let at = match param_at(&q)? {
        Some(t) => Some(t),
        None => accept_datetime(&headers)?,
    };
    if let Some(t) = at {
        let v = db::state_at(&st.db, e, t).await?.ok_or_else(|| {
            ApiError::NothingAtDatetime(format!("Entry {e} did not exist yet at {}.", clock::rfc3339(t)))
        })?;
        require_visible(user, &world, &v)?;
        return Ok(timegate_redirect(
            uri::at(&uri::version(w, e, v.seq), t),
            &uri::entry(w, e),
            Some(&uri::versions(w, e)),
        ));
    }

    let v = db::latest(&st.db, e).await?.ok_or_else(|| ApiError::NotFound(format!("No entry {e}.")))?;
    if v.deleted {
        return Err(gone(&v, w));
    }
    require_visible(user, &world, &v)?;
    Ok(entry_rep(&world, &v, user, fmt).into_response())
}

pub async fn patch(
    State(st): State<AppState>,
    Path((w, e)): Path<(i64, i64)>,
    Fmt(fmt): Fmt,
    Authenticated(user): Authenticated,
    pre: Preconditions,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let world = load_entry_world(&st.db, w, e).await?;
    let current = db::latest(&st.db, e).await?.ok_or_else(|| ApiError::NotFound(format!("No entry {e}.")))?;
    if current.deleted {
        return Err(gone(&current, w));
    }
    require_manage(Some(&user), &world)?;
    require_content_type(&headers, &[MERGE_PATCH], MERGE_PATCH, HeaderName::from_static("accept-patch"))?;
    let verified = pre.verify(&entry_rep(&world, &current, Some(&user), fmt).etag())?;

    let mut doc = current.content.to_json();
    merge_patch(&mut doc, &parse_json(&body)?);
    let content = EntryContent::from_json(doc)?;
    if content.relationships.iter().any(|r| r.target == e) {
        return Err(ApiError::Unprocessable("An entry cannot have a relationship with itself.".into()));
    }
    let new_targets = content
        .relationships
        .iter()
        .map(|r| r.target)
        .filter(|t| !current.content.relationships.iter().any(|r| r.target == *t))
        .collect();
    check_targets(&st, w, new_targets).await?;

    if content == current.content {
        // Nothing changed: no new version.
        let _ = verified;
        return Ok(entry_rep(&world, &current, Some(&user), fmt).into_response());
    }
    db::append_version(&st.db, &current, user.id, &content, false, verified).await?;
    let v = db::latest(&st.db, e).await?.ok_or_else(|| ApiError::Internal("entry vanished".into()))?;
    Ok(entry_rep(&world, &v, Some(&user), fmt).into_response())
}

/// Appends a tombstone version. The entry is gone (410) from now on, but the past
/// still remembers it.
pub async fn delete(
    State(st): State<AppState>,
    Path((w, e)): Path<(i64, i64)>,
    Fmt(fmt): Fmt,
    Authenticated(user): Authenticated,
    pre: Preconditions,
) -> Result<Response, ApiError> {
    let world = load_entry_world(&st.db, w, e).await?;
    let current = db::latest(&st.db, e).await?.ok_or_else(|| ApiError::NotFound(format!("No entry {e}.")))?;
    if current.deleted {
        return Err(gone(&current, w));
    }
    require_manage(Some(&user), &world)?;
    let verified = pre.verify(&entry_rep(&world, &current, Some(&user), fmt).etag())?;
    db::append_version(&st.db, &current, user.id, &current.content, true, verified).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub async fn relationships(
    State(st): State<AppState>,
    Path((w, e)): Path<(i64, i64)>,
    Query(q): Query<Params>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let world = load_entry_world(&st.db, w, e).await?;
    let user = user.as_ref();
    let at = param_at(&q)?;
    if at.is_none() {
        if let Some(t) = accept_datetime(&headers)? {
            return Ok(timegate_redirect(
                uri::at(&uri::relationships(w, e), t),
                &uri::relationships(w, e),
                None,
            ));
        }
    }

    let v = match at {
        Some(t) => db::state_at(&st.db, e, t).await?.ok_or_else(|| {
            ApiError::NothingAtDatetime(format!("Entry {e} did not exist yet at {}.", clock::rfc3339(t)))
        })?,
        None => db::latest(&st.db, e).await?.ok_or_else(|| ApiError::NotFound(format!("No entry {e}.")))?,
    };
    if v.deleted {
        return Err(gone(&v, w));
    }
    require_visible(user, &world, &v)?;

    let pin = |href: String| match at {
        Some(t) => uri::at(&href, t),
        None => href,
    };
    let mut items = Vec::new();
    for r in &v.content.relationships {
        let target = match at {
            Some(t) => db::state_at(&st.db, r.target, t).await?,
            None => db::latest(&st.db, r.target).await?,
        };
        let mut item = Hal::anonymous()
            .prop("type", &r.kind)
            .prop("target", r.target)
            .link(Rel::Related, pin(uri::entry(w, r.target)));
        if let Some(t) = target.filter(|t| !t.deleted && (!t.content.secret || can_manage(user, &world))) {
            item = item.prop("targetName", &t.content.name).prop("targetKind", t.content.kind);
        }
        items.push(item);
    }

    let up = match at {
        Some(t) => uri::at(&uri::version(w, e, v.seq), t),
        None => uri::entry(w, e),
    };
    let hal = Hal::new(pin(uri::relationships(w, e)))
        .prop("entry", e)
        .prop("count", items.len())
        .link(Rel::Up, Link::new(up).title(&v.content.name))
        .links(
            Rel::Related,
            v.content
                .relationships
                .iter()
                .map(|r| Link::new(pin(uri::entry(w, r.target))).name(&r.kind))
                .collect(),
        )
        .embed("relationships", items);
    let rep = match at {
        Some(t) => Rep::hal(&hal.prop("at", clock::rfc3339(t)), fmt)
            .cache(cache_past(user, t))
            .header(HeaderName::from_static("memento-datetime"), clock::http_date(t)),
        None => Rep::hal(&hal, fmt).cache(cache_current(user)).header(header::VARY, VARY_TIME),
    };
    Ok(rep.into_response())
}
