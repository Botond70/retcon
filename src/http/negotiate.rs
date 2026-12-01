//! Proactive content negotiation (`Accept`) and request media type checks (`Content-Type`).

use axum::{
    extract::FromRequestParts,
    http::{HeaderMap, HeaderName, header, request::Parts},
};

use super::problem::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    HalJson,
    Json,
    HalXml,
    Xml,
}

impl Format {
    /// In order of server preference (used to break ties between equal q-values).
    pub const ALL: [Format; 4] = [Format::HalJson, Format::Json, Format::HalXml, Format::Xml];

    pub fn media_type(self) -> &'static str {
        match self {
            Format::HalJson => "application/hal+json",
            Format::Json => "application/json",
            Format::HalXml => "application/hal+xml",
            Format::Xml => "application/xml",
        }
    }

    pub fn is_xml(self) -> bool {
        matches!(self, Format::HalXml | Format::Xml)
    }
}

struct MediaRange {
    typ: String,
    sub: String,
    q: f32,
}

fn parse_accept(accept: &str) -> Vec<MediaRange> {
    accept
        .split(',')
        .filter_map(|part| {
            let mut pieces = part.split(';');
            let media = pieces.next()?.trim().to_ascii_lowercase();
            let (typ, sub) = media.split_once('/')?;
            let mut q = 1.0;
            for p in pieces {
                if let Some((k, v)) = p.split_once('=') {
                    if k.trim().eq_ignore_ascii_case("q") {
                        q = v.trim().parse::<f32>().unwrap_or(0.0).clamp(0.0, 1.0);
                    }
                }
            }
            Some(MediaRange { typ: typ.trim().into(), sub: sub.trim().into(), q })
        })
        .collect()
}

/// The q-value the client assigns to `media`, taken from the most specific matching range.
fn quality(ranges: &[MediaRange], media: &str) -> f32 {
    let (t, s) = media.split_once('/').expect("media type has a slash");
    let mut best: Option<(u8, f32)> = None;
    for r in ranges {
        let specificity = if r.typ == t && r.sub == s {
            3
        } else if r.typ == t && r.sub == "*" {
            2
        } else if r.typ == "*" && r.sub == "*" {
            1
        } else {
            continue;
        };
        if best.is_none_or(|(sp, _)| specificity > sp) {
            best = Some((specificity, r.q));
        }
    }
    best.map_or(0.0, |(_, q)| q)
}

fn accept_header(headers: &HeaderMap) -> Option<String> {
    let joined = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join(",");
    (!joined.trim().is_empty()).then_some(joined)
}

/// `None` means 406 Not Acceptable. A missing `Accept` header means "anything".
pub fn negotiate(headers: &HeaderMap) -> Option<Format> {
    let Some(accept) = accept_header(headers) else {
        return Some(Format::HalJson);
    };
    let ranges = parse_accept(&accept);
    let mut best: Option<(Format, f32)> = None;
    for f in Format::ALL {
        let q = quality(&ranges, f.media_type());
        if q > 0.0 && best.is_none_or(|(_, bq)| q > bq) {
            best = Some((f, q));
        }
    }
    best.map(|(f, _)| f)
}

/// Whether an error should be rendered as `application/problem+xml`.
pub fn prefers_xml_problem(headers: &HeaderMap) -> bool {
    let Some(accept) = accept_header(headers) else {
        return false;
    };
    let r = parse_accept(&accept);
    let q = |m| quality(&r, m);
    let xml = q("application/problem+xml").max(q("application/xml")).max(q("application/hal+xml"));
    let json = q("application/problem+json").max(q("application/json")).max(q("application/hal+json"));
    xml > json
}

/// Extractor: the negotiated response format, or 406 before the handler runs.
pub struct Fmt(pub Format);

impl<S: Send + Sync> FromRequestParts<S> for Fmt {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        negotiate(&parts.headers).map(Fmt).ok_or(ApiError::NotAcceptable)
    }
}

pub const JSON_BODY: &str = "application/json";
pub const MERGE_PATCH: &str = "application/merge-patch+json";

/// Checks the request `Content-Type`; on mismatch, 415 advertising `expected` in the
/// `advertise` header (`Accept-Post` or `Accept-Patch`).
pub fn require_content_type(
    headers: &HeaderMap,
    allowed: &[&str],
    expected: &'static str,
    advertise: HeaderName,
) -> Result<(), ApiError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase());
    match ct {
        Some(ct) if allowed.contains(&ct.as_str()) => Ok(()),
        _ => Err(ApiError::UnsupportedMediaType { expected, advertise }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn with_accept(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT, HeaderValue::from_str(v).unwrap());
        h
    }

    #[test]
    fn negotiation() {
        assert_eq!(negotiate(&HeaderMap::new()), Some(Format::HalJson));
        assert_eq!(negotiate(&with_accept("*/*")), Some(Format::HalJson));
        assert_eq!(negotiate(&with_accept("application/json")), Some(Format::Json));
        assert_eq!(negotiate(&with_accept("application/xml")), Some(Format::Xml));
        assert_eq!(
            negotiate(&with_accept("application/json;q=0.5, application/xml")),
            Some(Format::Xml)
        );
        assert_eq!(negotiate(&with_accept("text/html")), None);
        assert_eq!(negotiate(&with_accept("application/*;q=0.1, application/hal+json;q=0")), Some(Format::Json));
        assert!(prefers_xml_problem(&with_accept("application/xml")));
        assert!(!prefers_xml_problem(&with_accept("text/html")));
    }
}
