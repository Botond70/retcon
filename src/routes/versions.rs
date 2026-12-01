//! `/worlds/{w}/entries/{e}/versions` (Memento TimeMap) and
//! `/worlds/{w}/entries/{e}/versions/{n}` (Mementos).
//!
//! A memento may carry `?at=`: the moment the client is browsing. The memento's
//! content is always version `n`, but every link to the rest of the world is pinned to
//! that moment — this is what keeps a client that follows links in the past.

use axum::{
    extract::{Path, Query, State},
    http::{HeaderName, header},
    response::{IntoResponse, Response},
};

use super::{Params, cache_current, cache_past, can_manage, load_entry_world, param_at, require_visible, uri};
use crate::{
    AppState, clock,
    db::{self, EntryVersion},
    http::{
        auth::MaybeUser,
        hal::{Hal, Link, Rel},
        negotiate::Fmt,
        problem::ApiError,
        rep::Rep,
    },
};

fn version_summary(w: i64, v: &EntryVersion) -> Hal {
    Hal::new(uri::version(w, v.entry_id, v.seq))
        .prop("version", v.seq)
        .prop("datetime", clock::rfc3339(v.created_at))
        .prop("author", &v.author)
        .prop("name", &v.content.name)
        .prop("deleted", v.deleted)
        .prop("secret", v.content.secret)
        .link(Rel::Author, uri::user(&v.author))
}

fn memento_link_header(w: i64, e: i64) -> String {
    format!(
        "<{}>; rel=\"original timegate\", <{}>; rel=\"timemap\"",
        uri::entry(w, e),
        uri::versions(w, e)
    )
}

pub async fn timemap(
    State(st): State<AppState>,
    Path((w, e)): Path<(i64, i64)>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
) -> Result<Response, ApiError> {
    let world = load_entry_world(&st.db, w, e).await?;
    let user = user.as_ref();
    let all = db::versions(&st.db, e).await?;
    let visible: Vec<&EntryVersion> =
        all.iter().filter(|v| !v.content.secret || can_manage(user, &world)).collect();
    if visible.is_empty() {
        if let Some(last) = all.last() {
            require_visible(user, &world, last)?;
        }
    }

    let mut hal = Hal::new(uri::versions(w, e))
        .prop("entry", e)
        .prop("count", visible.len())
        .link(Rel::Original, uri::entry(w, e))
        .link(Rel::TimeGate, uri::entry(w, e))
        .link(Rel::Up, uri::entry(w, e));
    if let (Some(first), Some(last)) = (visible.first(), visible.last()) {
        hal = hal
            .link(Rel::First, Link::new(uri::version(w, e, first.seq)).title(clock::rfc3339(first.created_at)))
            .link(Rel::Last, Link::new(uri::version(w, e, last.seq)).title(clock::rfc3339(last.created_at)));
    }
    let hal = hal
        .links(
            Rel::Memento,
            visible
                .iter()
                .map(|v| Link::new(uri::version(w, e, v.seq)).title(clock::rfc3339(v.created_at)))
                .collect(),
        )
        .embed("versions", visible.iter().map(|v| version_summary(w, v)).collect());

    Ok(Rep::hal(&hal, fmt)
        .cache(cache_current(user))
        .header(header::LINK, memento_link_header(w, e))
        .into_response())
}

pub async fn memento(
    State(st): State<AppState>,
    Path((w, e, n)): Path<(i64, i64, i64)>,
    Query(q): Query<Params>,
    Fmt(fmt): Fmt,
    MaybeUser(user): MaybeUser,
) -> Result<Response, ApiError> {
    let world = load_entry_world(&st.db, w, e).await?;
    let user = user.as_ref();
    let v = db::version(&st.db, e, n)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("Entry {e} has no version {n}.")))?;
    require_visible(user, &world, &v)?;
    if v.deleted {
        return Err(ApiError::Gone(format!(
            "Version {n} is the deletion of “{}”, at {}.",
            v.content.name,
            clock::rfc3339(v.created_at)
        )));
    }
    let latest = db::latest_seq(&st.db, e).await?;

    // The moment the client is browsing: explicit ?at=, else the version's own time.
    let requested = param_at(&q)?;
    let moment = requested.map_or(v.created_at, |t| t.max(v.created_at));
    let pin = |href: String| uri::at(&href, moment);
    let self_href = match requested {
        Some(t) => uri::at(&uri::version(w, e, n), t),
        None => uri::version(w, e, n),
    };

    let c = &v.content;
    let mut hal = Hal::new(self_href)
        .prop("id", e)
        .prop("worldId", w)
        .prop("kind", c.kind)
        .prop("name", &c.name)
        .prop("summary", &c.summary)
        .prop("body", &c.body)
        .prop("secret", c.secret)
        .prop("relationships", &c.relationships)
        .prop("version", v.seq)
        .prop("mementoDatetime", clock::rfc3339(v.created_at))
        .prop("browsingAt", clock::rfc3339(moment))
        .prop("author", &v.author)
        .link(Rel::Original, Link::new(uri::entry(w, e)).title("This entry today"))
        .link(Rel::TimeGate, uri::entry(w, e))
        .link(Rel::TimeMap, uri::versions(w, e))
        .link(Rel::VersionHistory, uri::versions(w, e))
        .link(Rel::LatestVersion, uri::version(w, e, latest))
        .link_if(n > 1, Rel::PredecessorVersion, uri::version(w, e, n - 1))
        .link_if(n < latest, Rel::SuccessorVersion, uri::version(w, e, n + 1))
        .link(Rel::Collection, Link::new(pin(uri::entries(w))).title("The canon at this moment"))
        .link(Rel::Up, Link::new(uri::world(w)).title(&world.name))
        .link(Rel::Author, uri::user(&v.author))
        .links(
            Rel::Related,
            c.relationships.iter().map(|r| Link::new(pin(uri::entry(w, r.target))).name(&r.kind)).collect(),
        )
        .link(Rel::Rc("relationships"), pin(uri::relationships(w, e)));
    if let Some((fw, fe)) = v.forked_from {
        hal = hal.link(Rel::Via, uri::entry(fw, fe));
    }

    Ok(Rep::hal(&hal, fmt)
        .cache(cache_past(user, moment))
        .header(HeaderName::from_static("memento-datetime"), clock::http_date(v.created_at))
        .header(header::LAST_MODIFIED, clock::http_date(v.created_at))
        .header(header::LINK, memento_link_header(w, e))
        .into_response())
}
