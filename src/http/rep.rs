//! A rendered representation: body bytes plus metadata. Rendering is separate from
//! sending so that write handlers can compute the ETag of the *current* representation
//! and check it against `If-Match` before changing anything.

use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use bytes::Bytes;

use super::{conditional::etag_of, hal::Hal, negotiate::Format};

pub struct Rep {
    status: StatusCode,
    body: Bytes,
    content_type: &'static str,
    headers: HeaderMap,
}

impl Rep {
    pub fn hal(hal: &Hal, fmt: Format) -> Self {
        let body = if fmt.is_xml() {
            Bytes::from(hal.to_xml())
        } else {
            let mut v = serde_json::to_vec_pretty(&hal.to_json()).expect("HAL serializes");
            v.push(b'\n');
            Bytes::from(v)
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::VARY, HeaderValue::from_static("Accept, Authorization"));
        Self { status: StatusCode::OK, body, content_type: fmt.media_type(), headers }
    }

    /// Strong entity tag of exactly these representation bytes.
    pub fn etag(&self) -> String {
        etag_of(&self.body)
    }

    pub fn status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    pub fn header(mut self, name: HeaderName, value: impl AsRef<str>) -> Self {
        if let Ok(v) = HeaderValue::from_str(value.as_ref()) {
            self.headers.insert(name, v);
        }
        self
    }

    pub fn cache(self, policy: &str) -> Self {
        self.header(header::CACHE_CONTROL, policy)
    }
}

impl IntoResponse for Rep {
    fn into_response(self) -> Response {
        let etag = self.etag();
        let mut res = Response::new(Body::from(self.body));
        *res.status_mut() = self.status;
        let h = res.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(self.content_type));
        if let Ok(v) = HeaderValue::from_str(&etag) {
            h.insert(header::ETAG, v);
        }
        h.extend(self.headers);
        res
    }
}
