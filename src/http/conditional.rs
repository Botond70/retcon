//! Conditional GET (`If-None-Match`, `If-Modified-Since` → 304) and `HEAD`.
//!
//! `HEAD` is turned into `GET` before routing and the body is dropped afterwards, so a
//! `HEAD` response carries exactly the headers — including `ETag` and `Content-Length` —
//! that the corresponding `GET` would.

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::Response,
};

use crate::clock;

pub fn etag_of(bytes: &[u8]) -> String {
    format!("\"{}\"", &blake3::hash(bytes).to_hex()[..27])
}

fn strip_weak(tag: &str) -> &str {
    tag.trim().strip_prefix("W/").unwrap_or(tag.trim())
}

/// Weak comparison, as required for `If-None-Match` (RFC 9110 §13.1.2).
fn none_match(header_value: &str, etag: &str) -> bool {
    let header_value = header_value.trim();
    header_value == "*"
        || header_value.split(',').any(|t| strip_weak(t) == strip_weak(etag))
}

pub async fn conditional(mut req: Request, next: Next) -> Response {
    let is_head = req.method() == Method::HEAD;
    if is_head {
        *req.method_mut() = Method::GET;
    }
    let is_get = req.method() == Method::GET;
    let if_none_match = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let if_modified_since = req
        .headers()
        .get(header::IF_MODIFIED_SINCE)
        .and_then(|v| v.to_str().ok())
        .and_then(clock::parse_http_date);

    let res = next.run(req).await;
    if !is_get || res.status() != StatusCode::OK {
        return if is_head { drop_body(res) } else { res };
    }

    let (mut parts, body) = res.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap_or_default();
    let h = &mut parts.headers;
    if !h.contains_key(header::ETAG) {
        if let Ok(v) = HeaderValue::from_str(&etag_of(&bytes)) {
            h.insert(header::ETAG, v);
        }
    }
    if !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len()));

    let etag = h.get(header::ETAG).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let last_modified = h
        .get(header::LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .and_then(clock::parse_http_date);
    // If-None-Match takes precedence; If-Modified-Since is only used without it.
    let not_modified = match (&if_none_match, if_modified_since, last_modified) {
        (Some(inm), _, _) => none_match(inm, etag),
        (None, Some(ims), Some(lm)) => lm <= ims,
        _ => false,
    };

    if not_modified {
        parts.status = StatusCode::NOT_MODIFIED;
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.remove(header::CONTENT_TYPE);
        return Response::from_parts(parts, Body::empty());
    }
    if is_head {
        return Response::from_parts(parts, Body::empty());
    }
    Response::from_parts(parts, Body::from(bytes))
}

fn drop_body(res: Response) -> Response {
    let (parts, _) = res.into_parts();
    Response::from_parts(parts, Body::empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn if_none_match_is_weak() {
        assert!(none_match("\"abc\"", "\"abc\""));
        assert!(none_match("W/\"abc\"", "\"abc\""));
        assert!(none_match("\"x\", \"abc\"", "\"abc\""));
        assert!(none_match("*", "\"abc\""));
        assert!(!none_match("\"abd\"", "\"abc\""));
    }
}
