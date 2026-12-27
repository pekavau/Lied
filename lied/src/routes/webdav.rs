//! WebDAV tree: `/orgs/<org-slug>/...`, `/my-parts/...` and
//! `/users/<user-slug>/library/...`.
//! App-password (HTTP Basic) auth.
//!
//! [`app_password_auth`] authenticates every request (401 +
//! `WWW-Authenticate: Basic` on failure, before any handler runs); the [`dav`]
//! handler then builds a per-request [`LiedFs`] scoped to that identity and
//! drives the request through `dav-server`, honoring soft-delete and per-role
//! visibility (issue #8). The filesystem backend lives in [`crate::webdav`].

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use dav_server::DavHandler;
use tower_governor::key_extractor::{KeyExtractor, SmartIpKeyExtractor};

use crate::auth::login_failures::{Admission, LoginFailures};
use crate::auth::webdav::{authenticate, AuthenticatedWebDavUser, Refusal, WebDavAuthError};
use crate::domain::audit_log::{audit, AuditContext};
use crate::state::AppState;
use crate::webdav::LiedFs;

pub fn router(state: &AppState) -> Router<AppState> {
    let failures = Arc::new(LoginFailures::new(state.config.ratelimit_login_per_min));
    Router::new()
        // `/*path` does not match an empty rest, and clients are often given
        // an address with its trailing slash.
        .route("/orgs", any(dav))
        .route("/orgs/", any(dav))
        .route("/orgs/*path", any(dav))
        .route("/my-parts", any(dav))
        .route("/my-parts/", any(dav))
        .route("/my-parts/*path", any(dav))
        .route("/users", any(dav))
        .route("/users/", any(dav))
        .route("/users/*path", any(dav))
        // `route_layer`, not `layer`: the app-password Basic challenge must
        // apply ONLY to these matched WebDAV routes, never to the router's
        // fallback. A plain `.layer()` also wraps the default fallback, and
        // `.merge()`ing this router into the app tree then makes that
        // auth-wrapped fallback the app-wide catch-all — so every unmatched
        // path (favicon, `/admin/`, typos) would answer `401 WWW-Authenticate:
        // Basic` instead of a clean 404 (issue #15, bug 1).
        .route_layer(middleware::from_fn_with_state(
            (state.clone(), failures),
            app_password_auth,
        ))
}

/// Authenticates every request under `/orgs` and `/users` via HTTP Basic +
/// app password (docs/design.md AppPassword entity). On success, the
/// authenticated user id/username are inserted into the request
/// extensions for downstream handlers; on failure, short-circuits with
/// `401` + `WWW-Authenticate: Basic` (RFC 7617) without reaching any
/// handler. The client is never told why; the log and the audit row say it
/// (issue #142).
async fn app_password_auth(
    State((state, failures)): State<(AppState, Arc<LoginFailures>)>,
    mut request: Request,
    next: Next,
) -> Response {
    let header_value = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // Correlate the audit row with the tracing span via the real request id
    // stamped by `SetRequestIdLayer`. This is middleware, so we read the
    // header off the `Request` directly rather than running the `RequestId`
    // extractor.
    let request_id = request
        .headers()
        .get(crate::routes::REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| uuid::Uuid::parse_str(s).ok());

    match authenticate(&state.db, header_value.as_deref(), request_id).await {
        Ok(user) => {
            request.extensions_mut().insert(user);
            next.run(request).await
        }
        Err(WebDavAuthError::Missing) => unauthorized_response(),
        Err(WebDavAuthError::Refused(refusal)) => {
            let address = SmartIpKeyExtractor.extract(&request).ok();
            // The address may come from a header the client can forge; the
            // peer is who really connected (the proxy, if there is one).
            let peer = request
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ConnectInfo(peer)| peer.ip());
            record_refusal(&state, &failures, &refusal, address, peer, request_id).await;
            unauthorized_response()
        }
        // Not a 401: the client would report, or even forget, a password that
        // is fine.
        Err(WebDavAuthError::Database(error)) => {
            tracing::error!(%error, "webdav login failed on the database");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Log and audit a failed login, unless it only repeats a recent one
/// ([`LoginFailures`]).
async fn record_refusal(
    state: &AppState,
    failures: &LoginFailures,
    refusal: &Refusal,
    address: Option<IpAddr>,
    peer: Option<IpAddr>,
    request_id: Option<uuid::Uuid>,
) {
    let reason = refusal.reason;
    let username = refusal.username.as_deref();
    let admission = failures.admit(address, username.unwrap_or_default(), reason);
    let address = address.map(|a| a.to_string());
    let peer = peer.map(|p| p.to_string());
    match admission {
        Admission::Record => {}
        Admission::LimitReached => {
            tracing::warn!(
                address,
                peer,
                "webdav login failed: too many different failures from this \
                 address, leaving out more for up to a minute"
            );
            return;
        }
        Admission::Skip => return,
    }
    tracing::warn!(username, address, peer, reason, "webdav login failed");
    audit(
        &state.db,
        &AuditContext {
            actor_user_id: refusal.user_id,
            org_id: None,
            request_id,
        },
        "auth.login_failed",
        "user",
        refusal.user_id,
        serde_json::json!({
            "username": username,
            "via": "webdav",
            "address": address,
            "peer": peer,
            "reason": reason,
        }),
    )
    .await;
}

fn unauthorized_response() -> Response {
    let mut response = StatusCode::UNAUTHORIZED.into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"Lied WebDAV\""),
    );
    response
}

/// The real WebDAV handler, reached only after successful app-password auth
/// (the [`AuthenticatedWebDavUser`] is in the request extensions). Builds a
/// per-request [`LiedFs`] scoped to that identity and drives the request
/// through `dav-server`, honoring soft-delete and per-role visibility.
async fn dav(State(state): State<AppState>, request: Request) -> Response {
    let Some(user) = request
        .extensions()
        .get::<AuthenticatedWebDavUser>()
        .cloned()
    else {
        // The auth middleware runs as a `route_layer` in front of this handler,
        // so a missing extension is an internal wiring error, not a client one.
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };

    let request_id = request
        .headers()
        .get(crate::routes::REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| uuid::Uuid::parse_str(s).ok());

    // The WebDAV `/users/<slug>/library` tree is keyed by user slug; resolve it
    // once for the private-library ownership check.
    let user_slug = match crate::domain::user::find_by_id(&state.db, user.user_id).await {
        Ok(Some(found)) => found.slug,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    if let Some(refusal) = refuse_before_dav(&request) {
        return refusal;
    }

    let fs = LiedFs::new(state.clone(), user.user_id, user_slug, request_id);
    let listing_failed = fs.listing_failed();
    let handler = DavHandler::builder()
        .filesystem(Box::new(fs))
        .locksystem(dav_server::fakels::FakeLs::new())
        .build_handler();

    let is_listing = request.method().as_str() == "PROPFIND";
    let response = handler.handle(request).await;
    let (parts, body) = response.into_parts();
    let body = axum::body::Body::new(body);
    if !is_listing {
        return Response::from_parts(parts, body);
    }
    // dav-server streams a listing under a 207 it has already decided on, so
    // whether every directory could be read is known only at its end. Wait for
    // that: an incomplete listing must not look like a complete one.
    match axum::body::to_bytes(body, usize::MAX).await {
        Ok(listing) if !listing_failed.load(Ordering::Relaxed) => {
            Response::from_parts(parts, axum::body::Body::from(listing))
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Requests refused with 403 before dav-server runs, because dav-server
/// would delete things first and ask the filesystem second (#26):
/// - MOVE and COPY outside the private library (and a personal annotation's
///   own directory): an existing destination is deleted before the rename,
///   and in the org tree that is a real file
///   ([`crate::webdav::fs::copy_move_permitted`]);
/// - DELETE of an org-tree directory: its files are deleted before the
///   directory removal is refused ([`crate::webdav::fs::delete_permitted`]).
fn refuse_before_dav(request: &Request) -> Option<Response> {
    let decoded = |uri: &axum::http::Uri| -> Option<String> {
        let path = dav_server::davpath::DavPath::from_uri(uri).ok()?;
        String::from_utf8(path.as_bytes().to_vec()).ok()
    };
    let is_move = match request.method().as_str() {
        "MOVE" => true,
        "COPY" => false,
        "DELETE" => {
            // An unparsable path is dav-server's (and the filesystem's) 404.
            let path = decoded(request.uri())?;
            return (!crate::webdav::fs::delete_permitted(&path))
                .then(|| StatusCode::FORBIDDEN.into_response());
        }
        _ => return None,
    };
    // A missing or unparsable Destination is dav-server's to answer (400).
    let destination = request
        .headers()
        .get("destination")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<axum::http::Uri>().ok())?;
    let (from, to) = (decoded(request.uri())?, decoded(&destination)?);
    (!crate::webdav::fs::copy_move_permitted(is_move, &from, &to))
        .then(|| StatusCode::FORBIDDEN.into_response())
}
