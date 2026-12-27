//! WebDAV `Authorization: Basic` resolution via app passwords (docs/design.md
//! AppPassword entity: "WebDAV `Authorization: Basic
//! base64(username:token)` resolves by...").
//!
//! This module implements the resolution algorithm only (decode → look up
//! user → prefix-narrow candidates → argon2 verify → touch `last_used_at`);
//! [`crate::routes::webdav`] wires it into actual axum middleware in front
//! of the `/orgs` and `/users/.../library` route trees.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::app_password::{prefix_of, verify_token, TOKEN_PREFIX};
use crate::domain::app_password as app_password_repo;
use crate::domain::audit_log::{audit, AuditContext};
use crate::domain::user as user_repo;

#[derive(Debug, Clone)]
pub struct AuthenticatedWebDavUser {
    pub user_id: Uuid,
    pub username: String,
}

#[derive(thiserror::Error, Debug)]
pub enum WebDavAuthError {
    /// No `Authorization` header: how a client normally opens, waiting to be
    /// asked for credentials. Not a failed login.
    #[error("no credentials")]
    Missing,
    #[error("login refused: {}", .0.reason)]
    Refused(Refusal),
    #[error("database error")]
    Database(#[from] sqlx::Error),
}

/// A failed login, as far as it may be recorded: never the password.
#[derive(Debug)]
pub struct Refusal {
    /// The account named, if there is one.
    pub user_id: Option<Uuid>,
    /// That account's username. `None` if there is no such account: what was
    /// sent may be a password typed into the wrong field.
    pub username: Option<String>,
    /// A stable word for the log and the audit row.
    pub reason: &'static str,
}

/// Decode an `Authorization: Basic <base64>` header value into
/// `(username, token)`.
fn decode_basic_auth(header_value: &str) -> Option<(String, String)> {
    let encoded = header_value.strip_prefix("Basic ")?;
    let decoded = STANDARD.decode(encoded).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    // Postgres text cannot hold a NUL, so querying with one would look like a
    // database failure.
    if text.contains('\0') {
        return None;
    }
    let (username, token) = text.split_once(':')?;
    Some((username.to_string(), token.to_string()))
}

/// Resolve an `Authorization` header value into an authenticated WebDAV
/// user via app-password Basic auth. On success, stamps `last_used_at` on
/// the matched app password and audits `auth.app_password_used`. On
/// failure, records nothing by itself: the caller ([`crate::routes::webdav`])
/// knows the client's address and records the [`Refusal`], throttled.
pub async fn authenticate(
    pool: &PgPool,
    authorization_header: Option<&str>,
    request_id: Option<Uuid>,
) -> Result<AuthenticatedWebDavUser, WebDavAuthError> {
    let header_value = authorization_header.ok_or(WebDavAuthError::Missing)?;
    let Some((username, token)) = decode_basic_auth(header_value) else {
        return Err(WebDavAuthError::Refused(Refusal {
            user_id: None,
            username: None,
            reason: "malformed_header",
        }));
    };

    let candidate_user = user_repo::find_by_username(pool, &username).await?;

    let Some(candidate_user) = candidate_user else {
        return Err(WebDavAuthError::Refused(Refusal {
            user_id: None,
            username: None,
            reason: "unknown_user",
        }));
    };

    match check_app_password(pool, candidate_user.id, &token).await? {
        Ok(app_password_id) => {
            audit(
                pool,
                &AuditContext {
                    actor_user_id: Some(candidate_user.id),
                    org_id: None,
                    request_id,
                },
                "auth.app_password_used",
                "app_password",
                Some(app_password_id),
                serde_json::json!({ "username": candidate_user.username }),
            )
            .await;
            Ok(AuthenticatedWebDavUser {
                user_id: candidate_user.id,
                username: candidate_user.username,
            })
        }
        Err(reason) => Err(WebDavAuthError::Refused(Refusal {
            user_id: Some(candidate_user.id),
            username: Some(candidate_user.username),
            reason,
        })),
    }
}

/// Whether `token` is a live app password of the user: its id, with
/// `last_used_at` stamped, or a stable word for why it is refused. Shared by
/// WebDAV and `POST /v1/tokens` (#147); the caller audits.
pub async fn check_app_password(
    pool: &PgPool,
    user_id: Uuid,
    token: &str,
) -> Result<Result<Uuid, &'static str>, sqlx::Error> {
    // Postgres text cannot hold a NUL, and no app password has one: querying
    // with it would fail for existing users only, and so tell them apart.
    if token.contains('\0') {
        return Ok(Err("wrong_app_password"));
    }
    let prefix = prefix_of(token);
    let candidates = app_password_repo::find_candidates_by_prefix(pool, user_id, &prefix).await?;

    // A revoked one is told by its prefix alone. Verifying it would cost an
    // argon2 hash per request, for as long as a lost device keeps retrying.
    let only_revoked = !candidates.is_empty() && candidates.iter().all(|c| c.revoked);

    for candidate in candidates.into_iter().filter(|c| !c.revoked) {
        if verify_token(token, &candidate.hash).unwrap_or(false) {
            app_password_repo::touch_last_used(pool, candidate.id).await?;
            return Ok(Ok(candidate.id));
        }
    }

    // The account password, or an app password a client has mangled, does not
    // even look like one: a different mistake from a wrong or shortened one.
    Ok(Err(if only_revoked {
        "revoked"
    } else if token.starts_with(TOKEN_PREFIX) {
        "wrong_app_password"
    } else {
        "not_an_app_password"
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_basic_auth_parses_username_and_token() {
        let encoded = STANDARD.encode("alice:lied_sometoken");
        let header = format!("Basic {encoded}");
        let (username, token) = decode_basic_auth(&header).unwrap();
        assert_eq!(username, "alice");
        assert_eq!(token, "lied_sometoken");
    }

    #[test]
    fn decode_basic_auth_rejects_non_basic_scheme() {
        assert!(decode_basic_auth("Bearer sometoken").is_none());
    }

    #[test]
    fn decode_basic_auth_rejects_malformed_base64() {
        assert!(decode_basic_auth("Basic not-valid-base64!!!").is_none());
    }

    #[test]
    fn decode_basic_auth_rejects_nul_which_postgres_cannot_store() {
        for credentials in ["a\0b:x", "ab:x\0"] {
            let header = format!("Basic {}", STANDARD.encode(credentials));
            assert!(decode_basic_auth(&header).is_none());
        }
    }

    #[test]
    fn decode_basic_auth_rejects_missing_colon() {
        let encoded = STANDARD.encode("no-colon-here");
        let header = format!("Basic {encoded}");
        assert!(decode_basic_auth(&header).is_none());
    }
}
