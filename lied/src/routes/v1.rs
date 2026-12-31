//! `/v1/...` — JSON REST tree. Session cookie or bearer token auth.
//!
//! `GET /v1/instruments` is gated behind [`BearerOrSession`] as of issue #4
//! (the `TODO(#4)` that used to mark it open is resolved here). This item
//! also adds the bearer-token mint endpoint (`POST /v1/tokens`) and the
//! app-password CRUD endpoints, scoped to the authenticated user. Other
//! domain entities land in later phase-1 items.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

use crate::auth::extractors::{BearerOrSession, ClientAddress, SessionCsrf};
use crate::auth::jwt::TokenScope;
use crate::auth::password::{verify_dummy, verify_password};
use crate::auth::ratelimit::login_rate_limit_layer;
use crate::domain::audit_log::{audit, AuditContext};
use crate::domain::user;
use crate::domain::{app_password, instrument};
use crate::error::AppError;
use crate::pagination::{Page, PageParams};
use crate::routes::json::ApiJson;
use crate::routes::openapi::{
    CommonErrors, Conflict409, JsonBodyErrors, NotFound404, Validation400,
};
use crate::routes::RequestId;
// Problem Details on a bad parameter (issue #66); see `routes::params`.
use crate::routes::params::{ApiListQuery, ApiPath as Path};
use crate::state::AppState;

// ── API version ─────────────────────────────────────────────────────────────

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
struct VersionInfo {
    api_version: &'static str,
    /// What this server can do beyond the first `/v1`, by name. A client asks
    /// here before it uses such a feature, because this server refuses requests
    /// it does not know. Ignore names you do not know; names are never taken
    /// away. A server that does not send the list has none of them.
    features: &'static [Feature],
}

crate::domain::text_enum! {
    /// Something a client must know the server has before relying on it (#157).
    /// How to add one: `docs/api-guidelines.md`, section 8.
    pub enum Feature {
        /// `POST /v1/tokens` takes an app password and returns a token that
        /// reads only the user's own parts (`scope`: `device`).
        DeviceTokens = "deviceTokens",
        /// `GET /v1/me/parts` has a `revision` for the whole list and the `size`
        /// of each file, so that a client can sync from it.
        PartsRevision = "partsRevision",
    }
}

/// Which API this is and what the server supports. Needs no login, so that a
/// client can ask before anybody types a password. To tell a Lied server from
/// any other, look at the `type` of a refused request, such as `GET /v1/me`
/// without a login: it starts with `https://lied/errors/`, on every version.
#[utoipa::path(
    get,
    path = "/",
    tag = "meta",
    summary = "API version and features",
    security(),
    responses(
        (status = 200, description = "API version and features", body = VersionInfo),
    )
)]
async fn version() -> Json<VersionInfo> {
    Json(VersionInfo {
        api_version: "v1",
        features: Feature::ALL,
    })
}

// ── Instruments ─────────────────────────────────────────────────────────────

/// `GET /v1/instruments` control parameters; `filter[family]` comes
/// alongside ([`ApiListQuery`]).
#[derive(Deserialize)]
struct InstrumentListQuery {
    limit: Option<u32>,
    offset: Option<u32>,
    sort: Option<String>,
}

/// List the instance-wide instrument controlled vocabulary, ordered by display name.
#[utoipa::path(
    get,
    path = "/instruments",
    tag = "instruments",
    summary = "List instruments",
    params(
        ("limit"  = Option<u32>, Query, description = "Page size (default 50, max 200)"),
        ("offset" = Option<u32>, Query, description = "Page offset"),
        ("sort"   = Option<String>, Query,
            description = "Sort as `field`, `field:asc` or `field:desc` (a bare field sorts ascending). Allowed fields: `displayName` (default, ascending), `key`, `family`."),
        ("filter[family]" = Option<String>, Query,
            description = "Filter by family: `brass`, `woodwind`, `strings`, `percussion`, `keyboard`, `voice`, `other`"),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "Paginated instrument list",
            body = inline(Page<instrument::Instrument>)),
        CommonErrors,
        Validation400,
    )
)]
async fn list_instruments(
    _auth: BearerOrSession,
    State(state): State<AppState>,
    ApiListQuery {
        params: q,
        filters: raw_filters,
    }: ApiListQuery<InstrumentListQuery>,
) -> Result<Json<Page<instrument::Instrument>>, AppError> {
    let (limit, offset) = PageParams {
        limit: q.limit,
        offset: q.offset,
    }
    .resolve(state.config.default_page_size, state.config.max_page_size);
    let (sort_column, sort_direction) = crate::listing::resolve_sort(
        q.sort.as_deref(),
        instrument::SORT_ALLOWLIST,
        instrument::DEFAULT_SORT,
    )
    .map_err(AppError::Validation)?;
    let filters = crate::listing::resolve_filters(&raw_filters, instrument::FILTER_ALLOWLIST)
        .map_err(AppError::Validation)?;
    let family = match filters.iter().find(|(field, _)| field == "family") {
        None => None,
        Some((_, value)) if value.is_empty() => None,
        Some((_, value)) if instrument::FAMILIES.contains(&value.as_str()) => Some(value.as_str()),
        Some(_) => {
            return Err(AppError::field(
                "filter[family]",
                &format!("must be one of: {}", instrument::FAMILIES.join(", ")),
            ))
        }
    };

    let (items, total) = instrument::list_sorted(
        &state.db,
        i64::from(limit),
        i64::from(offset),
        sort_column,
        sort_direction,
        family,
    )
    .await?;

    Ok(Json(Page {
        items,
        total,
        limit,
        offset,
    }))
}

// ── Token minting ────────────────────────────────────────────────────────────

/// Request body for `POST /v1/tokens`.
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MintTokenRequest {
    /// Optional active org id to record in the token (docs/design.md JWT
    /// claims: `org`, nullable). The caller must be a member of it, or a
    /// system admin, or the mint is refused with `403` (#124). The claim is
    /// context only (it attributes the token's audit rows to that org); it
    /// is **not** a scope: every request is authorized by the caller's own
    /// memberships and assignments.
    org: Option<Uuid>,
    /// Login identifier. Required when no session cookie is present.
    username: Option<String>,
    /// The account password, or one of the user's app passwords. Required
    /// when no session cookie is present.
    password: Option<String>,
}

/// Bearer JWT returned by `POST /v1/tokens`.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
struct Token {
    token: String,
    expires_at: chrono::DateTime<chrono::Utc>,
    /// `device` if an app password was used, otherwise `full`.
    scope: TokenScope,
}

/// Mint a fresh bearer JWT from an existing session cookie or username/password.
#[utoipa::path(
    post,
    path = "/tokens",
    tag = "auth",
    summary = "Mint a bearer token",
    description = "Authenticate via an existing session cookie (common path: logged into admin UI) \
                   or via `username`+`password` in the body (programmatic path). \
                   Hence the security list: anonymous (with credentials in the body) \
                   or a `session` cookie; a bearer token is not accepted here. \
                   The cookie path is a cookie-authenticated write, so it must carry the \
                   session's CSRF token (the `lied_csrf` cookie) in the `HX-CSRF` header; \
                   the username/password path needs no header. \
                   The returned token is valid for the configured lifetime (default 30 days).\n\n\
                   **An app password** gets a `device` token instead, meant for an app that \
                   keeps the app password and asks again when the token runs out. It is valid \
                   for one hour and only reads what its user plays, whatever their role: \
                   `GET /v1/me`, `GET /v1/me/parts` and the files listed there. Anything else \
                   is a 403 (`https://lied/errors/device-token-not-allowed`). A 401 here means \
                   that the app password is wrong or was revoked; a 429 that too many devices \
                   behind one address asked at once: try again after a moment.",
    // `()` = anonymous allowed (credentials in the body); `session` = an
    // existing admin-console cookie, which `mint_token` checks first.
    security((), ("session" = [])),
    request_body = MintTokenRequest,
    responses(
        (status = 200, description = "Bearer JWT minted", body = Token),
        (status = 403, description = "Session cookie presented without a matching `HX-CSRF` header, \
                                      or `org` names an organization the caller is not a member of",
         body = crate::routes::openapi::ProblemDetails, content_type = "application/problem+json"),
        // 401 = bad credentials, 429 = login rate limit, 500 = internal — all
        // RFC 7807 ProblemDetails bodies.
        CommonErrors,
        JsonBodyErrors,
        Validation400,
    )
)]
async fn mint_token(
    State(state): State<AppState>,
    session: tower_sessions::Session,
    // Minting from the cookie is a cookie-authenticated write (issue #72):
    // without the guard a cross-site page could mint a token for the victim.
    // It sits before `ApiJson` so it runs before the body is parsed, and a
    // logged-in session is always held to it, even when the body also
    // carries credentials, so the rule does not depend on the body.
    _csrf: SessionCsrf,
    RequestId(request_id): RequestId,
    client: ClientAddress,
    ApiJson(body): ApiJson<MintTokenRequest>,
) -> Result<Json<Token>, AppError> {
    let request_id = Some(request_id);

    let session_user = crate::auth::session::current_user_id(&session)
        .await
        .ok()
        .flatten();
    let login = match (session_user, &body.username, &body.password) {
        (Some(user_id), ..) => Login {
            user_id,
            app_password: None,
        },
        (None, Some(username), Some(password)) => {
            log_in(&state, username, password, client, request_id).await?
        }
        _ => return Err(AppError::Unauthorized),
    };
    let user_id = login.user_id;
    let scope = match login.app_password {
        None => TokenScope::Full,
        Some(_) => TokenScope::Device,
    };

    // The `org` claim must name an org the caller acts in (#124): a member,
    // or a system admin (owner-equivalent everywhere,
    // `access::effective_role`). Otherwise anyone could attribute audit rows
    // to any org. `403` whether or not the org exists.
    if let Some(org_id) = body.org {
        if crate::domain::access::effective_role(&state.db, org_id, user_id)
            .await?
            .is_none()
        {
            return Err(AppError::Forbidden);
        }
    }

    let (token, claims) = state
        .jwt_keyring
        .mint_scoped(user_id, body.org, scope)
        .map_err(|_| AppError::Internal(anyhow::anyhow!("failed to mint bearer token")))?;

    audit(
        &state.db,
        &AuditContext {
            actor_user_id: Some(user_id),
            org_id: body.org,
            request_id,
        },
        "auth.token_minted",
        "user",
        Some(user_id),
        serde_json::json!({
            "jti": claims.jti,
            "scope": scope,
            "appPasswordId": login.app_password,
        }),
    )
    .await;

    Ok(Json(Token {
        token,
        expires_at: chrono::DateTime::from_timestamp(claims.exp, 0)
            .unwrap_or_else(chrono::Utc::now),
        scope,
    }))
}

/// Whose credentials `POST /v1/tokens` was given.
struct Login {
    user_id: Uuid,
    /// The app password used, if it was one: the token is then a device's.
    app_password: Option<Uuid>,
}

/// Check a username with an app password or the account password. A failure is
/// a 401 that does not say why; the log and the audit row do, as for WebDAV
/// (#142). The route's rate limit bounds how many there can be.
async fn log_in(
    state: &AppState,
    username: &str,
    password: &str,
    client: ClientAddress,
    request_id: Option<Uuid>,
) -> Result<Login, AppError> {
    // Postgres text cannot hold a NUL, so no user has one in their name.
    let found = if username.contains('\0') {
        None
    } else {
        user::find_by_username(&state.db, username).await?
    };
    let mut reason = match found {
        Some(_) => "wrong_password",
        None => "unknown_user",
    };

    if let Some(user) = found
        .as_ref()
        .filter(|_| password.starts_with(crate::auth::app_password::TOKEN_PREFIX))
    {
        match crate::auth::webdav::check_app_password(&state.db, user.id, password).await? {
            Ok(id) => {
                return Ok(Login {
                    user_id: user.id,
                    app_password: Some(id),
                })
            }
            // Go on: nothing keeps an account password from starting like one.
            Err(refused) => reason = refused,
        }
    }

    // Same constant-time treatment as `/admin/login`: verify a dummy hash when
    // the user is absent / has no local password, so latency doesn't leak
    // account existence (username enumeration). See
    // `auth::password::verify_dummy`.
    let verified = match found.as_ref().and_then(|u| u.password_hash.as_deref()) {
        Some(hash) => verify_password(password, hash).unwrap_or(false),
        None => {
            verify_dummy();
            false
        }
    };
    let user_id = found.as_ref().map(|u| u.id);
    if let (true, Some(user_id)) = (verified, user_id) {
        return Ok(Login {
            user_id,
            app_password: None,
        });
    }

    // Only the name of an existing account: what was sent may be a password
    // typed into the wrong field.
    let username = found.as_ref().map(|u| u.username.as_str());
    let address = client.address.map(|a| a.to_string());
    let peer = client.peer.map(|p| p.to_string());
    tracing::warn!(username, address, peer, reason, "token login failed");
    audit(
        &state.db,
        &AuditContext {
            actor_user_id: user_id,
            org_id: None,
            request_id,
        },
        "auth.login_failed",
        "user",
        user_id,
        serde_json::json!({
            "username": username,
            "via": "token_mint",
            "address": address,
            "peer": peer,
            "reason": reason,
        }),
    )
    .await;
    Err(AppError::Unauthorized)
}

// ── App passwords ────────────────────────────────────────────────────────────

/// Request body for `POST /v1/app-passwords`.
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateAppPasswordRequest {
    /// Human-readable label (e.g. "iPad in rehearsal room"). Must be unique
    /// among the user's active app passwords.
    name: String,
}

/// Response from `POST /v1/app-passwords` — includes the plaintext token
/// shown exactly once.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
struct CreatedAppPassword {
    #[serde(flatten)]
    summary: app_password::AppPassword,
    /// Plaintext token shown exactly once at creation.
    ///
    /// Format: `lied_<base64url(32 bytes)>`. Store it now — it cannot be
    /// retrieved again.
    token: String,
}

/// Create a new app password for the authenticated user.
///
/// Returns the plaintext token exactly once; the server stores only an
/// argon2id hash. Use the token as the password in
/// `Authorization: Basic base64(username:token)` for WebDAV clients, or to
/// get a `device` token from `POST /v1/tokens`.
#[utoipa::path(
    post,
    path = "/app-passwords",
    tag = "app-passwords",
    summary = "Create a WebDAV app password",
    security(("bearer" = []), ("session" = [])),
    request_body = CreateAppPasswordRequest,
    responses(
        (status = 201, description = "App password created; token shown once",
            body = CreatedAppPassword),
        CommonErrors,
        JsonBodyErrors,
        Validation400,
        Conflict409,
    )
)]
async fn create_app_password(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    ApiJson(body): ApiJson<CreateAppPasswordRequest>,
) -> Result<(StatusCode, Json<CreatedAppPassword>), AppError> {
    let (summary, token) = app_password::issue(&state.db, auth.user.id, &body.name)
        .await
        .map_err(|err| match err {
            // A clash on the `(user_id, name)` unique index (active ones only) is a conflict with
            // current state, not an `If-Match` precondition failure, so it is a
            // `409` (docs/design.md, HTTP & REST API conventions). The endpoint has no
            // precondition semantics; `412` was wrong.
            app_password::AppPasswordError::DuplicateName => AppError::Conflict(format!(
                "an active app password named '{}' already exists",
                body.name
            )),
            app_password::AppPasswordError::Generate => {
                AppError::Internal(anyhow::anyhow!("failed to generate app password"))
            }
            app_password::AppPasswordError::Database(e) => AppError::Database(e),
        })?;

    audit(
        &state.db,
        &AuditContext {
            actor_user_id: Some(auth.user.id),
            org_id: auth.org,
            request_id: Some(request_id),
        },
        "auth.app_password_created",
        "app_password",
        Some(summary.id),
        serde_json::json!({ "name": body.name, "prefix": summary.prefix }),
    )
    .await;

    Ok((
        StatusCode::CREATED,
        Json(CreatedAppPassword { summary, token }),
    ))
}

/// List the authenticated user's own app passwords (metadata only — no hashes or plaintext).
#[utoipa::path(
    get,
    path = "/app-passwords",
    tag = "app-passwords",
    summary = "List app passwords",
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 200, description = "App password list",
            body = Vec<app_password::AppPassword>),
        CommonErrors,
    )
)]
async fn list_app_passwords(
    auth: BearerOrSession,
    State(state): State<AppState>,
) -> Result<Json<Vec<app_password::AppPassword>>, AppError> {
    let items = app_password::list_for_user(&state.db, auth.user.id).await?;
    Ok(Json(items))
}

/// Revoke one of the authenticated user's own app passwords, or delete a
/// revoked one.
///
/// An active app password is revoked: it stops working at once, its name is
/// free again, and it stays in the list with its `revokedAt`. One that is
/// already revoked is deleted from the list. Repeating the request by accident
/// therefore never ends more than the access that was to be ended.
///
/// Revoking does not end any web session or invalidate any bearer token. A
/// `device` token obtained with this app password runs out within the hour.
#[utoipa::path(
    delete,
    path = "/app-passwords/{appPasswordId}",
    tag = "app-passwords",
    summary = "Revoke an app password, or delete a revoked one",
    params(
        ("appPasswordId" = Uuid, Path, description = "App password ID"),
    ),
    security(("bearer" = []), ("session" = [])),
    responses(
        (status = 204, description = "App password revoked, or deleted if it already was"),
        CommonErrors,
        Validation400,
        NotFound404,
    )
)]
async fn revoke_app_password(
    auth: BearerOrSession,
    State(state): State<AppState>,
    RequestId(request_id): RequestId,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    let (action, payload) = if app_password::revoke(&state.db, id, auth.user.id).await? {
        ("auth.app_password_revoked", serde_json::json!({}))
    } else {
        let deleted = app_password::delete_revoked(&state.db, id, auth.user.id)
            .await?
            .ok_or(AppError::NotFound)?;
        (
            "auth.app_password_deleted",
            serde_json::json!({ "name": deleted.name, "prefix": deleted.prefix }),
        )
    };

    audit(
        &state.db,
        &AuditContext {
            actor_user_id: Some(auth.user.id),
            org_id: auth.org,
            request_id: Some(request_id),
        },
        action,
        "app_password",
        Some(id),
        payload,
    )
    .await;

    Ok(StatusCode::NO_CONTENT)
}

// ── Router ───────────────────────────────────────────────────────────────────

/// Compose the full `/v1` route tree with its OpenAPI annotations, but **no
/// state-dependent middleware**. This is the single source of truth for the
/// `/v1` surface: [`router`] wraps it with the session layer for production,
/// and the OpenAPI CI gate (`tests/openapi.rs`) builds the served spec from it
/// directly — so the documented spec cannot drift from the mounted routes.
///
/// `login_per_min` scopes the brute-force rate-limit bucket to
/// `POST /v1/tokens` only; it affects middleware, not the emitted spec (any
/// value produces the same paths), which is why the spec test can pass an
/// arbitrary number.
pub fn api_router(login_per_min: u32) -> OpenApiRouter<AppState> {
    // `POST /v1/tokens` runs the same `find_by_username` + `verify_password`
    // as `/admin/login`, so it is the same brute-force surface and gets
    // the same per-IP login rate-limit bucket (docs/design.md: login/password
    // endpoints 10/min). Scoped to this route only, not the whole tree.
    let token_router = OpenApiRouter::new()
        .routes(routes!(mint_token))
        .layer(login_rate_limit_layer(login_per_min));

    OpenApiRouter::new()
        .routes(routes!(version))
        .routes(routes!(list_instruments))
        .merge(token_router)
        .routes(routes!(list_app_passwords, create_app_password))
        .routes(routes!(revoke_app_password))
        // The caller's own views: who am I (issue #97).
        .merge(crate::routes::me::router())
        // Org/User/Membership management (issue #5) — see `routes::orgs` for
        // the handlers; merged rather than re-declared here so that module
        // owns its own route table end to end.
        .merge(crate::routes::orgs::router())
        // Work/Arrangement/Voice/Tag management (issue #6) — see
        // `routes::arrangements`.
        .merge(crate::routes::arrangements::router())
        // File upload/download streamed to/from MinIO (issue #7) — see
        // `routes::files`.
        .merge(crate::routes::files::router())
        // Collections + CollectionItems (issue #9) — see `routes::collections`.
        .merge(crate::routes::collections::router())
        // Sections of a standing collection (issue #103) — see
        // `routes::collection_sections`.
        .merge(crate::routes::collection_sections::router())
        // Part assignments (issue #10) — see `routes::part_assignments`.
        .merge(crate::routes::part_assignments::router())
        // One player on one part across a whole collection (issue #55).
        .merge(crate::routes::bulk_assignments::router())
        // Conductor's global annotations on an arrangement (issue #36).
        .merge(crate::routes::global_annotations::router())
}

pub fn router(state: AppState) -> OpenApiRouter<AppState> {
    // The `/v1` tree accepts session-cookie *or* bearer auth (docs/design.md
    // "Route-tree boundary"), so it needs the same `SessionManagerLayer` the
    // `/admin` tree carries: without it the bare `Session` extractor in
    // `mint_token` 500s, and `BearerOrSession` can never resolve a session
    // cookie (it would silently fall through to bearer-only). The layer
    // shares the store + cookie name with `/admin`, so a cookie set by
    // `/admin/login` authenticates `/v1` calls too.
    let session_layer =
        crate::auth::session::build_session_layer(state.db.clone(), state.config.secure_cookies);

    // A cookie client that logged in without loading an `/admin` page has no
    // CSRF cookie yet; this hands it one on any cookie-authenticated `/v1`
    // response, so a GET before the first write is enough (issue #72). It
    // sits inside the session layer, which it needs.
    let csrf_cookie_layer = axum::middleware::from_fn_with_state(
        state.clone(),
        crate::auth::csrf::v1_csrf_cookie_middleware,
    );

    api_router(state.config.ratelimit_login_per_min)
        .layer(csrf_cookie_layer)
        .layer(session_layer)
}
