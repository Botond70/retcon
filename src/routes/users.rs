//! `/users`, `/users/{username}` — the (hardcoded) game masters and players.

use axum::{
    extract::{Path, State},
    response::{IntoResponse, Response},
};

use super::uri;
use crate::{
    AppState,
    db::{self, UserRow},
    http::{
        auth::MaybeUser,
        hal::{Hal, Link, Rel},
        negotiate::Fmt,
        problem::ApiError,
        rep::Rep,
    },
};

// The user list is fixed at start-up, so it can be cached for a while.
const USER_CACHE: &str = "public, max-age=3600";

fn user_hal(u: &UserRow) -> Hal {
    Hal::new(uri::user(&u.username))
        .prop("username", &u.username)
        .prop("displayName", &u.display_name)
        .prop("role", &u.role)
        .link(Rel::Collection, uri::users())
        .link(
            Rel::Rc("worlds"),
            Link::new(uri::with_query(&uri::worlds(), &[("owner", u.username.clone())]))
                .title(format!("Worlds run by {}", u.display_name)),
        )
}

pub async fn list(
    State(st): State<AppState>,
    Fmt(fmt): Fmt,
    MaybeUser(_): MaybeUser,
) -> Result<Response, ApiError> {
    let users = db::list_users(&st.db).await?;
    let hal = Hal::new(uri::users())
        .link(Rel::Up, "/")
        .links(Rel::Item, users.iter().map(|u| Link::new(uri::user(&u.username))).collect())
        .prop("count", users.len())
        .embed("users", users.iter().map(user_hal).collect());
    Ok(Rep::hal(&hal, fmt).cache(USER_CACHE).into_response())
}

pub async fn get(
    State(st): State<AppState>,
    Path(username): Path<String>,
    Fmt(fmt): Fmt,
    MaybeUser(_): MaybeUser,
) -> Result<Response, ApiError> {
    let u = db::get_user(&st.db, &username)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("There is no user `{username}`.")))?;
    Ok(Rep::hal(&user_hal(&u), fmt).cache(USER_CACHE).into_response())
}
