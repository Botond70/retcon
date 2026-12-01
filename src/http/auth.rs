//! Stateless HTTP Basic authentication: credentials are verified on every request,
//! nothing is remembered between requests.

use argon2::{Argon2, PasswordHash, PasswordVerifier};
use axum::{
    extract::FromRequestParts,
    http::{HeaderMap, header, request::Parts},
};
use base64::{Engine, engine::general_purpose::STANDARD};

use super::problem::ApiError;
use crate::{AppState, db, domain::Role};

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub role: Role,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
}

/// Optional authentication. Wrong credentials are still a 401: a mistyped password is
/// never silently treated as "anonymous".
pub struct MaybeUser(pub Option<User>);

/// Required authentication: 401 with `WWW-Authenticate` if absent.
pub struct Authenticated(pub User);

impl FromRequestParts<AppState> for MaybeUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        authenticate(&parts.headers, state).await.map(MaybeUser)
    }
}

impl FromRequestParts<AppState> for Authenticated {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        authenticate(&parts.headers, state)
            .await?
            .map(Authenticated)
            .ok_or(ApiError::Unauthenticated)
    }
}

async fn authenticate(headers: &HeaderMap, state: &AppState) -> Result<Option<User>, ApiError> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Ok(None);
    };
    let value = value.to_str().map_err(|_| ApiError::InvalidCredentials)?;
    let (scheme, encoded) = value.trim().split_once(' ').ok_or(ApiError::InvalidCredentials)?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return Err(ApiError::InvalidCredentials);
    }
    let decoded = STANDARD
        .decode(encoded.trim())
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .ok_or(ApiError::InvalidCredentials)?;
    let (username, password) = decoded.split_once(':').ok_or(ApiError::InvalidCredentials)?;

    let Some((user, hash)) = db::find_user_with_hash(&state.db, username).await? else {
        return Err(ApiError::InvalidCredentials);
    };
    let password = password.to_owned();
    let ok = tokio::task::spawn_blocking(move || {
        PasswordHash::new(&hash)
            .map(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
            .unwrap_or(false)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    if ok { Ok(Some(user)) } else { Err(ApiError::InvalidCredentials) }
}
