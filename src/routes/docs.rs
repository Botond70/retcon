//! Documentation: Swagger UI (`/docs`), the OpenAPI description (`/openapi.yaml`) and
//! the descriptions of the `rc:` link relations (`/docs/rels/{rel}`).
//!
//! Swagger UI needs a looser Content-Security-Policy than the API, so only its two
//! routes get one; everything else keeps the strict default set in `main.rs`.

use axum::{
    Router,
    extract::Path,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};
use tower_http::set_header::SetResponseHeaderLayer;

use super::options;
use crate::{AppState, http::problem::ApiError};

const DOCS_HTML: &str = include_str!("../../static/docs.html");
const DOCS_JS: &str = include_str!("../../static/swagger-initializer.js");
const OPENAPI: &str = include_str!("../../openapi.yaml");
const DOCS_CACHE: &str = "public, max-age=300";

pub const SWAGGER_CSP: &str = "default-src 'none'; \
    script-src 'self' https://cdn.jsdelivr.net; \
    style-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net; \
    img-src 'self' data: https://cdn.jsdelivr.net; \
    font-src 'self' data: https://cdn.jsdelivr.net; \
    connect-src 'self'; \
    frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

fn text(content_type: &'static str, body: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (header::CACHE_CONTROL, HeaderValue::from_static(DOCS_CACHE)),
        ],
        body,
    )
        .into_response()
}

const RELS: &[(&str, &str)] = &[
    ("worlds", "The collection of all worlds (campaigns, settings)."),
    ("users", "The collection of users (game masters, players, admins)."),
    ("me", "The user resource of the authenticated user."),
    ("entries", "The entries (canon) of a world. Accepts Accept-Datetime and ?at= to view the past."),
    ("sessions", "The recorded sessions of a world; each links to the canon as of that session."),
    ("forks", "Alternate timelines forked from a world. POST to fork."),
    ("relationships", "The typed relationships of an entry to other entries of its world."),
    ("fork-point", "The canon of the parent world at the moment this world was forked from it."),
];

async fn rel(Path(rel): Path<String>) -> Result<Response, ApiError> {
    let (_, doc) = RELS
        .iter()
        .find(|(name, _)| *name == rel)
        .ok_or_else(|| ApiError::NotFound(format!("There is no link relation `rc:{rel}`.")))?;
    let body = format!("rc:{rel}\n\n{doc}\n");
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8")),
            (header::CACHE_CONTROL, HeaderValue::from_static(DOCS_CACHE)),
        ],
        body,
    )
        .into_response())
}

pub fn router() -> Router<AppState> {
    let swagger = Router::new()
        .route(
            "/docs",
            get(|| async { text("text/html; charset=utf-8", DOCS_HTML) })
                .merge(options("GET, HEAD, OPTIONS", None, None)),
        )
        .route(
            "/docs/swagger-initializer.js",
            get(|| async { text("text/javascript; charset=utf-8", DOCS_JS) })
                .merge(options("GET, HEAD, OPTIONS", None, None)),
        )
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(SWAGGER_CSP),
        ));

    Router::new()
        .route(
            "/openapi.yaml",
            get(|| async { text("application/yaml", OPENAPI) }).merge(options("GET, HEAD, OPTIONS", None, None)),
        )
        .route("/docs/rels/{rel}", get(rel).merge(options("GET, HEAD, OPTIONS", None, None)))
        .merge(swagger)
}
