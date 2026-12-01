//! Optimistic concurrency with `If-Match`.
//!
//! Every database function that modifies an existing entry or world takes a
//! [`Verified`] token. The only way to obtain one is [`Preconditions::verify`], which
//! answers 428 when `If-Match` is missing and 412 when it is stale. So "forgot to check
//! the precondition" is not a bug that can be written: it does not compile.

use axum::{
    extract::FromRequestParts,
    http::{header, request::Parts},
};

use super::problem::ApiError;

/// Extractor capturing `If-Match`. It never rejects by itself, so a handler can first
/// answer 401/403/404 and only then demand the precondition.
pub struct Preconditions {
    if_match: Option<String>,
}

/// Proof that `If-Match` matched the current representation.
#[must_use]
pub struct Verified(());

impl Preconditions {
    /// Strong comparison, as required for `If-Match` (RFC 9110 §13.1.1).
    pub fn verify(&self, current_etag: &str) -> Result<Verified, ApiError> {
        let Some(value) = self.if_match.as_deref() else {
            return Err(ApiError::PreconditionRequired);
        };
        let value = value.trim();
        let matches = value == "*"
            || value
                .split(',')
                .map(str::trim)
                .any(|tag| !tag.starts_with("W/") && tag == current_etag);
        if matches {
            Ok(Verified(()))
        } else {
            Err(ApiError::PreconditionFailed { current_etag: current_etag.to_owned() })
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Preconditions {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let if_match = parts
            .headers
            .get(header::IF_MATCH)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        Ok(Self { if_match })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pre(v: Option<&str>) -> Preconditions {
        Preconditions { if_match: v.map(str::to_owned) }
    }

    #[test]
    fn if_match_semantics() {
        assert!(matches!(pre(None).verify("\"a\""), Err(ApiError::PreconditionRequired)));
        assert!(pre(Some("\"a\"")).verify("\"a\"").is_ok());
        assert!(pre(Some("*")).verify("\"a\"").is_ok());
        assert!(pre(Some("\"b\", \"a\"")).verify("\"a\"").is_ok());
        assert!(matches!(
            pre(Some("W/\"a\"")).verify("\"a\""),
            Err(ApiError::PreconditionFailed { .. })
        ));
        assert!(matches!(
            pre(Some("\"b\"")).verify("\"a\""),
            Err(ApiError::PreconditionFailed { .. })
        ));
    }
}
