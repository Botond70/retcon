//! RFC 9457 Problem Details.
//!
//! Handlers return [`ApiError`]. Its `IntoResponse` attaches a [`Problem`] to the
//! response; the [`render_problems`] middleware then serializes it as
//! `application/problem+json` or `application/problem+xml` (whichever the client
//! prefers) and fills in `instance`. The same middleware converts any other error
//! response — axum's own 404/405, path parsing rejections — into a problem document,
//! so no error can leave the server in any other shape.

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};

use super::{hal::xml_escape, negotiate};

const PROBLEM_BASE: &str = "tag:retcon.local,2026:problems/";
pub const WWW_AUTHENTICATE: &str = r#"Basic realm="retcon", charset="UTF-8""#;

#[derive(Debug, Clone)]
pub struct Problem {
    pub status: StatusCode,
    pub type_uri: String,
    pub title: String,
    pub detail: Option<String>,
    pub extensions: Map<String, Value>,
}

impl Problem {
    fn typed(status: StatusCode, slug: &str, title: &str) -> Self {
        Self {
            status,
            type_uri: format!("{PROBLEM_BASE}{slug}"),
            title: title.to_owned(),
            detail: None,
            extensions: Map::new(),
        }
    }

    /// `about:blank` problem: the title must be the status code's reason phrase.
    pub fn generic(status: StatusCode) -> Self {
        Self {
            status,
            type_uri: "about:blank".into(),
            title: status.canonical_reason().unwrap_or("Error").into(),
            detail: None,
            extensions: Map::new(),
        }
    }

    fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }

    fn ext(mut self, k: &str, v: Value) -> Self {
        self.extensions.insert(k.into(), v);
        self
    }

    fn to_json(&self, instance: &str) -> Vec<u8> {
        let mut o = Map::new();
        o.insert("type".into(), json!(self.type_uri));
        o.insert("title".into(), json!(self.title));
        o.insert("status".into(), json!(self.status.as_u16()));
        if let Some(d) = &self.detail {
            o.insert("detail".into(), json!(d));
        }
        o.insert("instance".into(), json!(instance));
        for (k, v) in &self.extensions {
            o.insert(k.clone(), v.clone());
        }
        serde_json::to_vec_pretty(&Value::Object(o)).expect("problem serializes")
    }

    /// RFC 9457 Appendix B XML format.
    fn to_xml(&self, instance: &str) -> String {
        let mut s = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<problem xmlns=\"urn:ietf:rfc:7807\">\n",
        );
        let mut el = |name: &str, value: &str| {
            s.push_str(&format!("  <{name}>{}</{name}>\n", xml_escape(value)));
        };
        el("type", &self.type_uri);
        el("title", &self.title);
        el("status", &self.status.as_u16().to_string());
        if let Some(d) = &self.detail {
            el("detail", d);
        }
        el("instance", instance);
        for (k, v) in &self.extensions {
            match v {
                Value::Array(items) => {
                    s.push_str(&format!("  <{k}>\n"));
                    for i in items {
                        let text = i.as_str().map(str::to_owned).unwrap_or_else(|| i.to_string());
                        s.push_str(&format!("    <i>{}</i>\n", xml_escape(&text)));
                    }
                    s.push_str(&format!("  </{k}>\n"));
                }
                Value::String(t) => s.push_str(&format!("  <{k}>{}</{k}>\n", xml_escape(t))),
                other => s.push_str(&format!("  <{k}>{}</{k}>\n", xml_escape(&other.to_string()))),
            }
        }
        s.push_str("</problem>\n");
        s
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("authentication required")]
    Unauthenticated,
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("secret entry")]
    Secret,
    #[error("not found: {0}")]
    NotFound(String),
    #[error("nothing at datetime: {0}")]
    NothingAtDatetime(String),
    #[error("gone: {0}")]
    Gone(String),
    #[error("not acceptable")]
    NotAcceptable,
    #[error("unsupported media type, expected {expected}")]
    UnsupportedMediaType {
        expected: &'static str,
        /// `Accept-Post` or `Accept-Patch`, advertising what would have worked.
        advertise: HeaderName,
    },
    #[error("unprocessable: {0}")]
    Unprocessable(String),
    #[error("precondition required")]
    PreconditionRequired,
    #[error("precondition failed")]
    PreconditionFailed { current_etag: String },
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        ApiError::Internal(e.to_string())
    }
}

impl ApiError {
    fn problem(&self) -> Problem {
        use StatusCode as S;
        match self {
            ApiError::BadRequest(d) => Problem::typed(S::BAD_REQUEST, "bad-request", "Bad request").detail(d),
            ApiError::Unauthenticated => {
                Problem::typed(S::UNAUTHORIZED, "authentication-required", "Authentication required")
                    .detail("This operation needs HTTP Basic credentials.")
            }
            ApiError::InvalidCredentials => {
                Problem::typed(S::UNAUTHORIZED, "invalid-credentials", "Invalid credentials")
                    .detail("The username or password in the Authorization header is wrong.")
            }
            ApiError::Forbidden(d) => Problem::typed(S::FORBIDDEN, "forbidden", "Forbidden").detail(d),
            ApiError::Secret => Problem::typed(S::FORBIDDEN, "secret-entry", "This canon is secret")
                .detail("Only the world's game master (or an admin) can read secret entries."),
            ApiError::NotFound(d) => Problem::typed(S::NOT_FOUND, "not-found", "Not found").detail(d),
            ApiError::NothingAtDatetime(d) => {
                Problem::typed(S::NOT_FOUND, "nothing-at-datetime", "Did not exist at that time").detail(d)
            }
            ApiError::Gone(d) => Problem::typed(S::GONE, "entry-deleted", "Entry deleted").detail(d),
            ApiError::NotAcceptable => Problem::typed(S::NOT_ACCEPTABLE, "not-acceptable", "Not acceptable")
                .detail("None of the media types in the Accept header can be produced.")
                .ext("acceptable", json!(negotiate::Format::ALL.map(|f| f.media_type()))),
            ApiError::UnsupportedMediaType { expected, .. } => {
                Problem::typed(S::UNSUPPORTED_MEDIA_TYPE, "unsupported-media-type", "Unsupported media type")
                    .detail(format!("The request body must be {expected}."))
            }
            ApiError::Unprocessable(d) => {
                Problem::typed(S::UNPROCESSABLE_ENTITY, "invalid-content", "Invalid content").detail(d)
            }
            ApiError::PreconditionRequired => {
                Problem::typed(S::PRECONDITION_REQUIRED, "if-match-required", "If-Match required").detail(
                    "Send the ETag you last saw in an If-Match header, so that you cannot \
                     overwrite changes you have not seen.",
                )
            }
            ApiError::PreconditionFailed { current_etag } => {
                Problem::typed(S::PRECONDITION_FAILED, "version-conflict", "Version conflict")
                    .detail("The resource changed since you last read it. Fetch it again, re-apply your change and retry.")
                    .ext("currentETag", json!(current_etag))
            }
            ApiError::Internal(_) => Problem::generic(S::INTERNAL_SERVER_ERROR),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let ApiError::Internal(msg) = &self {
            tracing::error!("internal error: {msg}");
        }
        let problem = self.problem();
        let mut res = Response::new(Body::empty());
        *res.status_mut() = problem.status;
        match &self {
            ApiError::Unauthenticated | ApiError::InvalidCredentials => {
                res.headers_mut()
                    .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static(WWW_AUTHENTICATE));
            }
            ApiError::UnsupportedMediaType { expected, advertise } => {
                res.headers_mut()
                    .insert(advertise.clone(), HeaderValue::from_static(expected));
            }
            _ => {}
        }
        res.extensions_mut().insert(problem);
        res
    }
}

/// Middleware: renders every error response as an RFC 9457 problem document.
pub async fn render_problems(req: Request, next: Next) -> Response {
    let xml = negotiate::prefers_xml_problem(req.headers());
    let instance = req.uri().path().to_owned();
    let res = next.run(req).await;
    let status = res.status();
    if !(status.is_client_error() || status.is_server_error()) {
        return res;
    }

    let (mut parts, body) = res.into_parts();
    let problem = match parts.extensions.remove::<Problem>() {
        Some(p) => p,
        None => {
            let is_problem = parts
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|ct| ct.starts_with("application/problem+"));
            if is_problem {
                return Response::from_parts(parts, body);
            }
            // Framework-generated error (unknown route, 405, path rejection…).
            let text = to_bytes(body, 64 * 1024).await.unwrap_or_default();
            let text = String::from_utf8_lossy(&text).trim().to_owned();
            let mut p = Problem::generic(status);
            if !text.is_empty() {
                p.detail = Some(text);
            }
            p
        }
    };

    let (content_type, bytes) = if xml {
        ("application/problem+xml", problem.to_xml(&instance).into_bytes())
    } else {
        ("application/problem+json", problem.to_json(&instance))
    };
    let h = &mut parts.headers;
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::VARY, HeaderValue::from_static("Accept"));
    h.remove(header::CONTENT_LENGTH);
    h.remove(header::ETAG);
    h.remove(header::LAST_MODIFIED);
    Response::from_parts(parts, Body::from(bytes))
}
