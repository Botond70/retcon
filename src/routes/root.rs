//! `/` — the single entry point. Everything else is reachable from here by links.

use axum::response::{IntoResponse, Response};

use super::{cache_current, uri};
use crate::http::{
    auth::MaybeUser,
    hal::{Hal, Link, Rel},
    negotiate::Fmt,
    rep::Rep,
};

pub async fn get(Fmt(fmt): Fmt, MaybeUser(user): MaybeUser) -> Response {
    let mut hal = Hal::new("/")
        .prop("title", "Retcon")
        .prop(
            "description",
            "A time-travelling canon tracker. Follow the links; add Accept-Datetime \
             (or follow a session's memento link) to browse the canon as it was.",
        )
        .link(Rel::Rc("worlds"), Link::new(uri::worlds()).title("All worlds"))
        .link(Rel::Rc("users"), Link::new(uri::users()).title("Game masters and players"))
        .link(
            Rel::ServiceDesc,
            Link::new("/openapi.yaml").media_type("application/yaml").title("OpenAPI description"),
        )
        .link(Rel::ServiceDoc, Link::new("/docs").media_type("text/html").title("Swagger UI"));
    if let Some(u) = &user {
        hal = hal
            .prop("authenticatedAs", &u.username)
            .link(Rel::Rc("me"), Link::new(uri::user(&u.username)).title("You"));
    }
    Rep::hal(&hal, fmt).cache(cache_current(user.as_ref())).into_response()
}
