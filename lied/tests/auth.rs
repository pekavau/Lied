//! Integration tests for issue #4 (Auth): create-admin + login, the
//! mutual independence of session/bearer/app-password auth, WebDAV
//! Basic-auth via app passwords, login rate-limiting, the audit log, and a
//! real `PostgresStore` session round-trip.
//!
//! Each test gets a fresh database on a shared ephemeral Postgres (no
//! fixture pollution between tests, per CLAUDE.md Testing posture) and
//! applies every migration with `sqlx::migrate!`.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use lied::auth;
use lied::config::{AppConfig, Secret};
use lied::domain::user;
use lied::state::AppState;
use sqlx::PgPool;
use tower::{Service, ServiceExt};
use uuid::Uuid;

/// A fresh database with every migration applied.
struct TestDb {
    _container: common::SharedServer,
    pool: PgPool,
}

impl TestDb {
    async fn create_and_migrate() -> Self {
        let (container, pool) = common::test_db().await;

        Self {
            _container: container,
            pool,
        }
    }
}

/// A minimal `AppConfig` for tests: no real S3 endpoint is contacted by any
/// auth flow, so the S3 fields are filled with harmless placeholders.
fn test_config() -> AppConfig {
    AppConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        database_url: Secret::from("postgres://unused/unused".to_string()),
        s3_endpoint: "http://localhost:9000".to_string(),
        s3_bucket: "lied-test".to_string(),
        s3_access_key_id: Secret::from("test".to_string()),
        s3_secret_access_key: Secret::from("test".to_string()),
        s3_region: "us-east-1".to_string(),
        s3_version_retention_days: 30,
        jwt_signing_key: Secret::from("test-signing-key-material-for-auth-tests".to_string()),
        jwt_lifetime_days: 30,
        max_upload_bytes: 1,
        max_request_bytes: 256 * 1024,
        max_files_per_voice: 1,
        max_arrangements_per_org: None,
        max_page_size: 200,
        default_page_size: 50,
        ratelimit_auth_per_min: 120,
        ratelimit_anon_per_min: 20,
        ratelimit_login_per_min: 10,
        metrics_enabled: false,
        docs_enabled: true,
        tracing_pretty: false,
        secure_cookies: false,
    }
}

/// Build an `AppState` directly (bypassing `AppState::connect`, which also
/// dials S3 — no auth flow under test needs MinIO reachable).
fn test_state(pool: PgPool, config: AppConfig) -> AppState {
    let jwt_keyring = Arc::new(auth::jwt::Keyring::from_single_key(
        config.jwt_signing_key.expose(),
        config.jwt_lifetime_days,
    ));

    let s3_config = aws_sdk_s3::config::Builder::new()
        .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
        .region(aws_sdk_s3::config::Region::new(config.s3_region.clone()))
        .endpoint_url(&config.s3_endpoint)
        .credentials_provider(aws_sdk_s3::config::Credentials::new(
            config.s3_access_key_id.expose(),
            config.s3_secret_access_key.expose(),
            None,
            None,
            "lied-test",
        ))
        .force_path_style(true)
        .build();

    AppState {
        config: Arc::new(config),
        db: pool,
        s3: aws_sdk_s3::Client::from_conf(s3_config),
        metrics: None,
        jwt_keyring,
    }
}

/// Bootstraps a system admin via `auth::admin::create_admin`, mirroring the
/// `lied-server create-admin` CLI subcommand's core logic.
async fn bootstrap_admin(pool: &PgPool, username: &str, password: &str) -> user::User {
    auth::admin::create_admin(
        pool,
        auth::admin::CreateAdminParams {
            username,
            email: None,
            display_name: "Test Admin",
            password,
        },
    )
    .await
    .expect("create_admin should succeed")
}

// ---------------------------------------------------------------------------
// Item 2: create-admin bootstraps an admin, and login works against it.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_admin_bootstraps_a_working_login() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    assert!(admin.is_system_admin);

    // A fresh, unbacked `Session` (no axum request involved) is sufficient
    // to exercise `auth::session::login` directly.
    let store = tower_sessions_sqlx_store::PostgresStore::new(db.pool.clone());
    let session = tower_sessions::Session::new(None, std::sync::Arc::new(store), None);

    let logged_in = auth::session::login(
        &db.pool,
        &session,
        "admin",
        "correct horse battery staple",
        None,
    )
    .await
    .expect("login should succeed with the bootstrap credentials");
    assert_eq!(logged_in.id, admin.id);

    let stored_user_id = auth::session::current_user_id(&session)
        .await
        .expect("session read should succeed");
    assert_eq!(stored_user_id, Some(admin.id));
}

#[tokio::test]
async fn login_rejects_wrong_password_and_audits_failure() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;

    let store = tower_sessions_sqlx_store::PostgresStore::new(db.pool.clone());
    let session = tower_sessions::Session::new(None, std::sync::Arc::new(store), None);

    let result = auth::session::login(&db.pool, &session, "admin", "wrong password", None).await;
    assert!(matches!(
        result,
        Err(auth::session::LoginError::InvalidCredentials)
    ));

    let failure_count: i64 =
        sqlx::query_scalar!(r#"SELECT count(*) FROM audit_log WHERE action = 'auth.login_failed'"#)
            .fetch_one(&db.pool)
            .await
            .expect("count audit rows")
            .unwrap_or(0);
    assert_eq!(failure_count, 1, "a failed login should be audited");
}

/// A password typed into the console's username field stays out of the audit
/// log, and a NUL there is a wrong name, not a database error.
#[tokio::test]
async fn a_failed_console_login_records_only_existing_usernames() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let store = tower_sessions_sqlx_store::PostgresStore::new(db.pool.clone());
    let session = tower_sessions::Session::new(None, std::sync::Arc::new(store), None);
    for username in ["admin", "correct horse battery staple", "ad\0min"] {
        let result = auth::session::login(&db.pool, &session, username, "x", None).await;
        assert!(
            matches!(result, Err(auth::session::LoginError::InvalidCredentials)),
            "{username:?}"
        );
    }
    let recorded: Vec<_> = login_failures(&db.pool)
        .await
        .into_iter()
        .map(|(_, payload)| payload["username"].clone())
        .collect();
    assert_eq!(
        recorded,
        [
            "admin".into(),
            serde_json::Value::Null,
            serde_json::Value::Null
        ]
    );
}

// ---------------------------------------------------------------------------
// Item 8: audit log entries exist with secrets redacted.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_admin_audit_row_does_not_leak_the_password_hash() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;

    let row =
        sqlx::query!(r#"SELECT action, payload FROM audit_log WHERE action = 'auth.create_admin'"#)
            .fetch_one(&db.pool)
            .await
            .expect("create_admin should write an audit row");

    let payload = row.payload.expect("payload should be present");
    let payload_str = payload.to_string();
    assert!(!payload_str.contains("correct horse battery staple"));
    assert!(
        !payload_str.to_lowercase().contains("argon2"),
        "no argon2 PHC hash material should appear in the audit payload"
    );
}

// ---------------------------------------------------------------------------
// Item 5 + acceptance criteria: app passwords are independent of sessions.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn revoking_an_app_password_does_not_touch_the_session() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "alice", "correct horse battery staple").await;

    // Establish a session, independent of any app password.
    let store = tower_sessions_sqlx_store::PostgresStore::new(db.pool.clone());
    let session = tower_sessions::Session::new(None, std::sync::Arc::new(store), None);
    auth::session::login(
        &db.pool,
        &session,
        "alice",
        "correct horse battery staple",
        None,
    )
    .await
    .expect("login should succeed");

    // Create and then revoke an app password.
    let generated = auth::app_password::generate().expect("generate app password");
    let app_password_id = Uuid::now_v7();
    lied::domain::app_password::create(
        &db.pool,
        app_password_id,
        admin.id,
        "test device",
        &generated.hash,
        &generated.prefix,
    )
    .await
    .expect("app password creation should succeed");

    let revoked = lied::domain::app_password::revoke(&db.pool, app_password_id, admin.id)
        .await
        .expect("revoke should succeed");
    assert!(revoked);

    // The web session is untouched by the app-password revocation.
    let still_logged_in = auth::session::current_user_id(&session)
        .await
        .expect("session read should succeed");
    assert_eq!(still_logged_in, Some(admin.id));
}

#[tokio::test]
async fn web_logout_does_not_revoke_an_app_password() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "bob", "correct horse battery staple").await;

    let generated = auth::app_password::generate().expect("generate app password");
    let app_password_id = Uuid::now_v7();
    lied::domain::app_password::create(
        &db.pool,
        app_password_id,
        admin.id,
        "bob's tablet",
        &generated.hash,
        &generated.prefix,
    )
    .await
    .expect("app password creation should succeed");

    let store = tower_sessions_sqlx_store::PostgresStore::new(db.pool.clone());
    let session = tower_sessions::Session::new(None, std::sync::Arc::new(store), None);
    auth::session::login(
        &db.pool,
        &session,
        "bob",
        "correct horse battery staple",
        None,
    )
    .await
    .expect("login should succeed");

    auth::session::logout(&db.pool, &session, None)
        .await
        .expect("logout should succeed");

    // The app password is still active (not revoked) after a web logout.
    let still_active: Option<time::OffsetDateTime> = sqlx::query_scalar!(
        r#"SELECT revoked_at FROM app_password WHERE id = $1"#,
        app_password_id
    )
    .fetch_one(&db.pool)
    .await
    .expect("fetch app password");
    assert!(
        still_active.is_none(),
        "logout must not revoke any app password"
    );
}

// ---------------------------------------------------------------------------
// WebDAV: PROPFIND-equivalent auth gate, via the real axum router.
// ---------------------------------------------------------------------------

async fn build_test_app(pool: PgPool) -> axum::Router {
    let config = test_config();
    let state = test_state(pool, config);
    lied::routes::build_router(state)
}

/// Attach a `ConnectInfo<SocketAddr>` to a request so a route carrying the
/// login rate-limiter can extract a client IP under `oneshot`. The limiter's
/// `SmartIpKeyExtractor` keys on the forwarded headers or the peer IP; in
/// production that peer IP arrives via `into_make_service_with_connect_info`,
/// which `oneshot` does not wire up, so without this the limited routes
/// (`POST /admin/login`, `POST /v1/tokens`) 500 instead of reaching the
/// handler.
fn with_peer_ip<B>(mut request: axum::http::Request<B>) -> axum::http::Request<B> {
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            9000,
        ))));
    request
}

#[tokio::test]
async fn webdav_request_without_app_password_is_rejected_with_401() {
    let db = TestDb::create_and_migrate().await;
    let app = build_test_app(db.pool.clone()).await;

    let request = axum::http::Request::builder()
        .method("PROPFIND")
        .uri("/orgs")
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
    assert!(
        response
            .headers()
            .get(axum::http::header::WWW_AUTHENTICATE)
            .is_some(),
        "a 401 WebDAV response must carry WWW-Authenticate: Basic"
    );
}

#[tokio::test]
async fn webdav_request_with_valid_app_password_reaches_the_handler() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "carol", "correct horse battery staple").await;

    let generated = auth::app_password::generate().expect("generate app password");
    lied::domain::app_password::create(
        &db.pool,
        Uuid::now_v7(),
        admin.id,
        "carol's ipad",
        &generated.hash,
        &generated.prefix,
    )
    .await
    .expect("app password creation should succeed");

    let app = build_test_app(db.pool.clone()).await;

    let credentials = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("carol:{}", generated.plaintext),
    );
    let request = axum::http::Request::builder()
        .method("PROPFIND")
        .uri("/orgs")
        // Real WebDAV clients send a finite Depth; dav-server correctly refuses
        // infinite-depth PROPFIND on a collection with 403, so a missing Depth
        // header is not a meaningful "reaches the handler" signal.
        .header("Depth", "1")
        .header(
            axum::http::header::AUTHORIZATION,
            format!("Basic {credentials}"),
        )
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_ne!(
        response.status(),
        axum::http::StatusCode::UNAUTHORIZED,
        "a valid app password must not be rejected"
    );
    // 207 Multi-Status: the request authenticated and reached the real DavFs
    // (the `/orgs` collection lists, empty here since this user has no orgs).
    assert_eq!(response.status().as_u16(), 207);
}

#[tokio::test]
async fn webdav_app_password_use_is_audited_and_touches_last_used_at() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "dana", "correct horse battery staple").await;

    let generated = auth::app_password::generate().expect("generate app password");
    let app_password_id = Uuid::now_v7();
    lied::domain::app_password::create(
        &db.pool,
        app_password_id,
        admin.id,
        "dana's phone",
        &generated.hash,
        &generated.prefix,
    )
    .await
    .expect("app password creation should succeed");

    let result = auth::webdav::authenticate(
        &db.pool,
        Some(&format!(
            "Basic {}",
            base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("dana:{}", generated.plaintext)
            )
        )),
        None,
    )
    .await
    .expect("authentication should succeed");
    assert_eq!(result.user_id, admin.id);

    let last_used_at: Option<time::OffsetDateTime> = sqlx::query_scalar!(
        r#"SELECT last_used_at FROM app_password WHERE id = $1"#,
        app_password_id
    )
    .fetch_one(&db.pool)
    .await
    .expect("fetch app password");
    assert!(last_used_at.is_some());

    let audited: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) FROM audit_log WHERE action = 'auth.app_password_used'"#
    )
    .fetch_one(&db.pool)
    .await
    .expect("count audit rows")
    .unwrap_or(0);
    assert_eq!(audited, 1);
}

/// `PROPFIND /my-parts/` from `address` with the given `Authorization` value.
async fn webdav_status(app: &axum::Router, address: &str, authorization: Option<&str>) -> u16 {
    let mut request = axum::http::Request::builder()
        .method("PROPFIND")
        .uri("/my-parts/")
        .header("Depth", "1")
        .header("X-Forwarded-For", address);
    if let Some(value) = authorization {
        request = request.header(axum::http::header::AUTHORIZATION, value);
    }
    let request = with_peer_ip(request.body(axum::body::Body::empty()).unwrap());
    app.clone()
        .oneshot(request)
        .await
        .expect("request should run")
        .status()
        .as_u16()
}

fn basic(username: &str, password: &str) -> String {
    let encoded = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("{username}:{password}"),
    );
    format!("Basic {encoded}")
}

async fn login_failures(pool: &PgPool) -> Vec<(Option<Uuid>, serde_json::Value)> {
    sqlx::query_as(
        "SELECT actor_user_id, payload FROM audit_log
         WHERE action = 'auth.login_failed' ORDER BY at, id",
    )
    .fetch_all(pool)
    .await
    .expect("audit rows")
}

/// Issue #142: a failed WebDAV login says why in the audit log, and only
/// there; the client gets the same 401 every time.
#[tokio::test]
async fn a_failed_webdav_login_is_audited_with_its_reason() {
    let db = TestDb::create_and_migrate().await;
    let anna = bootstrap_admin(&db.pool, "anna", "correct horse battery staple").await;
    let (_, valid) = lied::domain::app_password::issue(&db.pool, anna.id, "phone")
        .await
        .expect("issue");
    let (old, revoked) = lied::domain::app_password::issue(&db.pool, anna.id, "old phone")
        .await
        .expect("issue");
    lied::domain::app_password::revoke(&db.pool, old.id, anna.id)
        .await
        .expect("revoke");
    let app = build_test_app(db.pool.clone()).await;
    let shortened = &valid[..valid.len() - 2];

    let attempts = [
        (basic("anna", shortened), Some("anna"), "wrong_app_password"),
        (
            basic("anna", "correct horse battery staple"),
            Some("anna"),
            "not_an_app_password",
        ),
        (basic("anna", &revoked), Some("anna"), "revoked"),
        // Not the name that was sent: it may be a password in the wrong field.
        (basic(&valid, "anna"), None, "unknown_user"),
        // Not a database error, which would be logged on every request.
        (basic("an\0na", "x"), None, "malformed_header"),
    ];
    // The opening request of every client carries no credentials: no failure.
    assert_eq!(webdav_status(&app, "192.0.2.7", None).await, 401);
    for (authorization, ..) in &attempts {
        let status = webdav_status(&app, "192.0.2.7", Some(authorization)).await;
        assert_eq!(status, 401);
    }
    assert_eq!(
        webdav_status(&app, "192.0.2.7", Some(&basic("anna", &valid))).await,
        207
    );

    let recorded = login_failures(&db.pool).await;
    assert_eq!(recorded.len(), attempts.len(), "{recorded:?}");
    for ((actor, payload), (_, username, reason)) in recorded.iter().zip(&attempts) {
        assert_eq!(
            *payload,
            serde_json::json!({
                "username": username,
                "via": "webdav",
                "address": "192.0.2.7",
                "peer": "127.0.0.1",
                "reason": reason,
            })
        );
        assert_eq!(*actor, (*username == Some("anna")).then_some(anna.id));
    }
}

/// Issue #142: a sync client repeats a wrong password on every request.
#[tokio::test]
async fn a_retrying_webdav_client_does_not_flood_the_audit_log() {
    let db = TestDb::create_and_migrate().await;
    let app = build_test_app(db.pool.clone()).await;
    for _ in 0..30 {
        let wrong = basic("anna", "lied_wrong");
        assert_eq!(webdav_status(&app, "192.0.2.7", Some(&wrong)).await, 401);
    }
    assert_eq!(login_failures(&db.pool).await.len(), 1);

    // Many usernames: invented ones are one and the same failure, real ones
    // are recorded up to LIED_RATELIMIT_LOGIN_PER_MIN per address.
    let limit = test_config().ratelimit_login_per_min as usize;
    for n in 0..limit + 5 {
        let guess = basic(&format!("invented{n}"), "lied_wrong");
        assert_eq!(webdav_status(&app, "192.0.2.7", Some(&guess)).await, 401);
    }
    assert_eq!(login_failures(&db.pool).await.len(), 1);
    for n in 0..limit + 5 {
        let name = format!("user{n}");
        bootstrap_admin(&db.pool, &name, "correct horse battery staple").await;
        let guess = basic(&name, "lied_wrong");
        assert_eq!(webdav_status(&app, "192.0.2.7", Some(&guess)).await, 401);
    }
    assert_eq!(login_failures(&db.pool).await.len(), limit);

    // Another address is not affected by it.
    let wrong = basic("anna", "lied_wrong");
    assert_eq!(webdav_status(&app, "192.0.2.8", Some(&wrong)).await, 401);
    assert_eq!(login_failures(&db.pool).await.len(), limit + 1);
}

/// Issue #142: a database failure is not a wrong password.
#[tokio::test]
async fn a_webdav_login_without_a_database_is_a_500() {
    let db = TestDb::create_and_migrate().await;
    let app = build_test_app(db.pool.clone()).await;
    db.pool.close().await;
    let status = webdav_status(&app, "192.0.2.7", Some(&basic("anna", "lied_x"))).await;
    assert_eq!(status, 500);
}

// ---------------------------------------------------------------------------
// Bearer tokens authenticate `/v1` requests; expired/invalid tokens 401.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bearer_token_authenticates_v1_instruments() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "erin", "correct horse battery staple").await;

    let config = test_config();
    let keyring = auth::jwt::Keyring::from_single_key(
        config.jwt_signing_key.expose(),
        config.jwt_lifetime_days,
    );
    let (token, _claims) = keyring.mint(admin.id, None).expect("mint token");

    let app = build_test_app(db.pool.clone()).await;
    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/instruments")
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::OK);
}

/// Regression: `POST /v1/tokens` must work through the *real* `/v1` router,
/// not just via a directly-constructed `Keyring`. The handler uses a bare
/// `tower_sessions::Session` extractor, which 500s unless the `/v1` tree
/// carries a `SessionManagerLayer` — a wiring gap the keyring-only tests
/// above could not catch (it only surfaced minting over HTTP). This test
/// exercises the username+password mint path end-to-end and then spends the
/// returned token on a gated endpoint.
#[tokio::test]
async fn post_v1_tokens_mints_a_usable_bearer_token() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "grace", "correct horse battery staple").await;

    let app = build_test_app(db.pool.clone()).await;

    // 1. Mint a token with username + password (the pure-programmatic path).
    let mint_request = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/tokens")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(
            r#"{"username":"grace","password":"correct horse battery staple"}"#,
        ))
        .unwrap();

    let mint_response = app
        .clone()
        .oneshot(with_peer_ip(mint_request))
        .await
        .expect("mint request should run");
    assert_eq!(
        mint_response.status(),
        axum::http::StatusCode::OK,
        "POST /v1/tokens must succeed (not 500 from a missing session layer)"
    );

    let body = axum::body::to_bytes(mint_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let token = json["token"].as_str().expect("response carries a token");

    // 2. Spend it on a gated endpoint to prove it's a real, valid token.
    let use_request = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/instruments")
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();

    let use_response = app
        .oneshot(use_request)
        .await
        .expect("instruments request should run");
    assert_eq!(use_response.status(), axum::http::StatusCode::OK);
}

/// Wrong credentials to `POST /v1/tokens` must be rejected with 401, not a
/// 500 — the same router-wiring regression surface as the success path.
#[tokio::test]
async fn post_v1_tokens_with_bad_password_returns_401() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "heidi", "correct horse battery staple").await;

    let app = build_test_app(db.pool.clone()).await;
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/tokens")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(
            r#"{"username":"heidi","password":"wrong"}"#,
        ))
        .unwrap();

    let response = app
        .oneshot(with_peer_ip(request))
        .await
        .expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}

/// Creating two app passwords with the same name for one user clashes on the
/// `(user_id, name)` unique index. The contract (the
/// `#[utoipa::path]` on the handler) is `409 Conflict` with an RFC 7807 body —
/// not `412`, which is reserved for `If-Match` preconditions this endpoint
/// doesn't have. Regression guard for the spec-vs-behavior drift fixed here.
#[tokio::test]
async fn creating_a_duplicate_app_password_name_returns_409() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "ivan", "correct horse battery staple").await;

    let config = test_config();
    let keyring = auth::jwt::Keyring::from_single_key(
        config.jwt_signing_key.expose(),
        config.jwt_lifetime_days,
    );
    let (token, _claims) = keyring.mint(admin.id, None).expect("mint token");

    let app = build_test_app(db.pool.clone()).await;

    let make_request = || {
        axum::http::Request::builder()
            .method("POST")
            .uri("/v1/app-passwords")
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(
                r#"{"name":"iPad in rehearsal room"}"#,
            ))
            .unwrap()
    };

    // First creation succeeds.
    let first = app
        .clone()
        .oneshot(make_request())
        .await
        .expect("first request should run");
    assert_eq!(first.status(), axum::http::StatusCode::CREATED);

    // Second creation with the same name clashes → 409 Conflict, problem+json.
    let second = app
        .oneshot(make_request())
        .await
        .expect("second request should run");
    assert_eq!(
        second.status(),
        axum::http::StatusCode::CONFLICT,
        "a duplicate app-password name must be 409, not 412"
    );
    assert_eq!(
        second
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/problem+json"),
        "error body must be RFC 7807 Problem Details"
    );
}

#[tokio::test]
async fn missing_credentials_on_v1_instruments_returns_401() {
    let db = TestDb::create_and_migrate().await;
    let app = build_test_app(db.pool.clone()).await;

    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/instruments")
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn garbage_bearer_token_on_v1_instruments_returns_401() {
    let db = TestDb::create_and_migrate().await;
    let app = build_test_app(db.pool.clone()).await;

    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/instruments")
        .header(axum::http::header::AUTHORIZATION, "Bearer not-a-real-jwt")
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expired_bearer_token_on_v1_instruments_returns_401() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "frank", "correct horse battery staple").await;

    // A keyring with a negative lifetime mints already-expired tokens.
    let config = test_config();
    let expired_keyring = auth::jwt::Keyring::from_single_key(config.jwt_signing_key.expose(), -1);
    let (token, _claims) = expired_keyring.mint(admin.id, None).expect("mint token");

    let app = build_test_app(db.pool.clone()).await;
    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/instruments")
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------------------
// Login rate limiting: repeated failed logins are throttled.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn repeated_login_attempts_are_eventually_rate_limited() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "grace", "correct horse battery staple").await;

    let mut config = test_config();
    config.ratelimit_login_per_min = 3;
    let state = test_state(db.pool.clone(), config);
    let app = lied::routes::build_router(state).into_make_service_with_connect_info::<SocketAddr>();

    let peer: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut saw_429 = false;

    for _ in 0..10 {
        let mut svc = app.clone().call(peer).await.expect("make service");
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/admin/login")
            .header(
                axum::http::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(axum::body::Body::from("username=grace&password=wrong"))
            .unwrap();

        let response = svc.call(request).await.expect("request should run");
        if response.status() == axum::http::StatusCode::TOO_MANY_REQUESTS {
            saw_429 = true;
            break;
        }
    }

    assert!(
        saw_429,
        "repeated login attempts from the same IP should eventually be rate-limited"
    );
}

/// Regression (#1): `POST /v1/tokens` runs the same password verify as
/// `/admin/login`, so it must share the per-IP login rate limit. Before the
/// fix this endpoint had no limiter — every attempt returned 401, never 429 —
/// making it an unthrottled brute-force bypass.
#[tokio::test]
async fn repeated_token_mint_attempts_are_rate_limited() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "judy", "correct horse battery staple").await;

    let mut config = test_config();
    config.ratelimit_login_per_min = 3;
    let state = test_state(db.pool.clone(), config);
    let app = lied::routes::build_router(state).into_make_service_with_connect_info::<SocketAddr>();

    let peer: SocketAddr = "127.0.0.1:12346".parse().unwrap();
    let mut saw_429 = false;

    for _ in 0..10 {
        let mut svc = app.clone().call(peer).await.expect("make service");
        let request = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/tokens")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(
                r#"{"username":"judy","password":"wrong"}"#,
            ))
            .unwrap();

        let response = svc.call(request).await.expect("request should run");
        if response.status() == axum::http::StatusCode::TOO_MANY_REQUESTS {
            saw_429 = true;
            break;
        }
    }

    assert!(
        saw_429,
        "POST /v1/tokens must be rate-limited like /admin/login (brute-force surface)"
    );
}

/// Read the `lied_session` cookie value out of a response's `Set-Cookie`
/// headers, if present.
fn session_cookie_value(response: &axum::response::Response) -> Option<String> {
    response
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|cookie| {
            cookie
                .strip_prefix("lied_session=")
                .map(|rest| rest.split(';').next().unwrap_or("").to_string())
        })
}

/// Regression (#3): a successful login must rotate the session id
/// (`session.cycle_id()`), so a session id an attacker planted in the
/// victim's browser before login cannot be reused afterward (session
/// fixation). We establish an anonymous session (the login page stores a
/// CSRF token), then log in carrying that cookie and assert the post-login
/// session id differs.
#[tokio::test]
async fn login_rotates_the_session_id_to_prevent_fixation() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "ivan", "correct horse battery staple").await;
    let app = build_test_app(db.pool.clone()).await;

    // 1. Load the login page to get an anonymous session cookie.
    let get_request = axum::http::Request::builder()
        .method("GET")
        .uri("/admin/login")
        .body(axum::body::Body::empty())
        .unwrap();
    let get_response = app
        .clone()
        .oneshot(get_request)
        .await
        .expect("login page request should run");
    let pre_login = session_cookie_value(&get_response)
        .expect("the login page should establish a session cookie");

    // 2. Log in carrying that cookie. A fixation-safe login issues a *new*
    //    session id on the response.
    let post_request = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/login")
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(
            axum::http::header::COOKIE,
            format!("lied_session={pre_login}"),
        )
        .body(axum::body::Body::from(
            "username=ivan&password=correct horse battery staple",
        ))
        .unwrap();
    let post_response = app
        .oneshot(with_peer_ip(post_request))
        .await
        .expect("login request should run");
    assert!(
        post_response.status().is_redirection(),
        "a successful login should redirect, got {}",
        post_response.status()
    );
    let post_login = session_cookie_value(&post_response)
        .expect("a successful login should set a session cookie");

    assert_ne!(
        pre_login, post_login,
        "login must rotate the session id (session-fixation defense)"
    );
}

// ---------------------------------------------------------------------------
// Item 10: real PostgresStore session round-trip (save -> load -> delete).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn postgres_session_store_round_trips_through_the_session_store_trait() {
    use tower_sessions::session::{Id, Record};
    use tower_sessions::session_store::SessionStore;
    use tower_sessions_sqlx_store::PostgresStore;

    let db = TestDb::create_and_migrate().await;
    let store = PostgresStore::new(db.pool.clone());

    let mut record = Record {
        id: Id::default(),
        data: std::collections::HashMap::from([(
            "user_id".to_string(),
            serde_json::json!(Uuid::now_v7()),
        )]),
        expiry_date: time::OffsetDateTime::now_utc() + time::Duration::hours(1),
    };

    store
        .create(&mut record)
        .await
        .expect("create should succeed against the real PostgresStore");

    let loaded = store
        .load(&record.id)
        .await
        .expect("load should succeed")
        .expect("the record should exist after create");
    assert_eq!(loaded.id, record.id);
    assert_eq!(loaded.data, record.data);

    store
        .delete(&record.id)
        .await
        .expect("delete should succeed");

    let after_delete = store
        .load(&record.id)
        .await
        .expect("load after delete should not error");
    assert!(
        after_delete.is_none(),
        "the record must be gone after delete"
    );
}

// ---------------------------------------------------------------------------
// Review fixes: audit request_id correlates with the request; CSRF cookie set.
// ---------------------------------------------------------------------------

/// Regression: an audit row's `request_id` must equal the `x-request-id` the
/// request was assigned (the value the tracing span logs), so a row can be
/// joined back to its log line. Before the fix the handlers minted a fresh,
/// unrelated UUID at the audit call site, so the column never matched.
#[tokio::test]
async fn audit_request_id_matches_the_response_request_id() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "peggy", "correct horse battery staple").await;
    let app = build_test_app(db.pool.clone()).await;

    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/login")
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(axum::body::Body::from(
            "username=peggy&password=correct horse battery staple",
        ))
        .unwrap();

    let response = app
        .oneshot(with_peer_ip(request))
        .await
        .expect("login request should run");
    assert!(response.status().is_redirection());

    let header_request_id = response
        .headers()
        .get(lied::routes::REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .expect("the response should carry a parseable x-request-id");

    let audited_request_id: Option<Uuid> = sqlx::query_scalar!(
        r#"SELECT request_id FROM audit_log WHERE action = 'auth.login_succeeded'"#
    )
    .fetch_one(&db.pool)
    .await
    .expect("a successful login should write an audit row");

    assert_eq!(
        audited_request_id,
        Some(header_request_id),
        "the audit row's request_id must match the request's x-request-id"
    );
}

/// Regression: a safe-method request through the `/admin` CSRF middleware must
/// receive the readable `lied_csrf` cookie (the second half of the
/// double-submit pair). Before the fix the token was only stored in the
/// session and never handed to the client, so no HTMX request could ever echo
/// it back in `HX-CSRF`.
#[tokio::test]
async fn safe_request_sets_the_readable_csrf_cookie() {
    let db = TestDb::create_and_migrate().await;
    let app = build_test_app(db.pool.clone()).await;

    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/admin/login")
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");

    let sets_csrf_cookie = response
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|cookie| cookie.starts_with("lied_csrf="));

    assert!(
        sets_csrf_cookie,
        "a GET through the admin CSRF middleware must set the readable lied_csrf cookie"
    );
}

// ---------------------------------------------------------------------------
// Issue #72: cookie-authenticated `/v1` writes need the CSRF token.
// ---------------------------------------------------------------------------

/// Read a `Set-Cookie` value by name from a response.
fn set_cookie_value(response: &axum::response::Response, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    response
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|raw| {
            raw.split(';')
                .next()
                .and_then(|first| first.trim().strip_prefix(&needle))
                .map(str::to_string)
        })
}

/// Log in through the real `/admin/login` flow, as a browser would, and
/// return `(cookie_header, csrf_token)`.
async fn browser_login(app: &axum::Router, username: &str, password: &str) -> (String, String) {
    let get = axum::http::Request::builder()
        .method("GET")
        .uri("/admin/login")
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(get).await.expect("login page");
    let anon = set_cookie_value(&resp, "lied_session").expect("anon session cookie");
    let csrf = set_cookie_value(&resp, "lied_csrf").expect("csrf cookie");

    let post = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/login")
        .header(
            axum::http::header::COOKIE,
            format!("lied_session={anon}; lied_csrf={csrf}"),
        )
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(axum::body::Body::from(format!(
            "username={username}&password={password}"
        )))
        .unwrap();
    let resp = app
        .clone()
        .oneshot(with_peer_ip(post))
        .await
        .expect("login submit");
    assert!(resp.status().is_redirection(), "login should succeed");
    let session = set_cookie_value(&resp, "lied_session").unwrap_or(anon);
    (format!("lied_session={session}; lied_csrf={csrf}"), csrf)
}

/// A JSON request to `/v1`, optionally with cookie / CSRF header / bearer.
fn v1_request(
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    csrf: Option<&str>,
    bearer: Option<&str>,
    body: &str,
) -> axum::http::Request<axum::body::Body> {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(axum::http::header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        builder = builder.header(axum::http::header::COOKIE, cookie);
    }
    if let Some(csrf) = csrf {
        builder = builder.header("HX-CSRF", csrf);
    }
    if let Some(token) = bearer {
        builder = builder.header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"));
    }
    with_peer_ip(
        builder
            .body(axum::body::Body::from(body.to_string()))
            .unwrap(),
    )
}

/// Assert `response` is the CSRF 403 Problem Details.
async fn assert_csrf_rejection(response: axum::response::Response) {
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/problem+json")
    );
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], 403);
    assert_eq!(json["type"], "https://lied/errors/csrf-token-invalid");
}

async fn app_password_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM app_password")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn cookie_write_to_v1_requires_the_csrf_header() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "kim", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;
    let (cookie, csrf) = browser_login(&app, "kim", "hunter2hunter2").await;

    // No header: refused, and nothing is written.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/app-passwords",
            Some(&cookie),
            None,
            None,
            r#"{"name":"forged"}"#,
        ))
        .await
        .unwrap();
    assert_csrf_rejection(response).await;

    // A wrong token is no better than none.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/app-passwords",
            Some(&cookie),
            Some("not-the-token"),
            None,
            r#"{"name":"forged"}"#,
        ))
        .await
        .unwrap();
    assert_csrf_rejection(response).await;
    assert_eq!(app_password_count(&db.pool).await, 0);

    // With the session's token: the write goes through.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/app-passwords",
            Some(&cookie),
            Some(&csrf),
            None,
            r#"{"name":"ipad"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);
    assert_eq!(app_password_count(&db.pool).await, 1);
}

#[tokio::test]
async fn cookie_reads_from_v1_need_no_csrf_header() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "lou", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;
    let (cookie, _csrf) = browser_login(&app, "lou", "hunter2hunter2").await;

    for uri in ["/v1/app-passwords", "/v1/instruments"] {
        let response = app
            .clone()
            .oneshot(v1_request("GET", uri, Some(&cookie), None, None, ""))
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK, "GET {uri}");
    }
}

#[tokio::test]
async fn bearer_writes_to_v1_need_no_csrf_header() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "max", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;
    let (cookie, _csrf) = browser_login(&app, "max", "hunter2hunter2").await;

    let config = test_config();
    let keyring = auth::jwt::Keyring::from_single_key(
        config.jwt_signing_key.expose(),
        config.jwt_lifetime_days,
    );
    let (token, _claims) = keyring.mint(admin.id, None).expect("mint token");

    // Bearer alone.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/app-passwords",
            None,
            None,
            Some(&token),
            r#"{"name":"script"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);

    // Bearer plus a session cookie: the bearer authenticates the request, so
    // it is judged as a bearer request and needs no header.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/app-passwords",
            Some(&cookie),
            None,
            Some(&token),
            r#"{"name":"script-with-cookie"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);

    // A bad bearer never falls back to the cookie: it is unauthenticated.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/app-passwords",
            Some(&cookie),
            None,
            Some("garbage"),
            r#"{"name":"nope"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn minting_a_token_from_the_cookie_requires_the_csrf_header() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "nia", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;
    let (cookie, csrf) = browser_login(&app, "nia", "hunter2hunter2").await;

    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/tokens",
            Some(&cookie),
            None,
            None,
            "{}",
        ))
        .await
        .unwrap();
    assert_csrf_rejection(response).await;

    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/tokens",
            Some(&cookie),
            Some(&csrf),
            None,
            "{}",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    // The username/password path has no session to protect: no header.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/tokens",
            None,
            None,
            None,
            r#"{"username":"nia","password":"hunter2hunter2"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
}

/// A request to `/v1` with an arbitrary `Authorization` header value.
fn v1_request_with_authorization(
    uri: &str,
    cookie: &str,
    authorization: &str,
    body: &str,
) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method("POST")
        .uri(uri)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(axum::http::header::COOKIE, cookie)
        .header(axum::http::header::AUTHORIZATION, authorization)
        .body(axum::body::Body::from(body.to_string()))
        .unwrap()
}

/// RFC 7235: the auth scheme is case-insensitive, so `bearer` is a bearer
/// credential and exempt from CSRF. Any other scheme is not ours and is a
/// 401 — never a silent fall-back to the cookie riding along with it.
#[tokio::test]
async fn authorization_scheme_is_case_insensitive_and_other_schemes_are_refused() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "ola", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;
    let (cookie, _csrf) = browser_login(&app, "ola", "hunter2hunter2").await;

    let config = test_config();
    let keyring = auth::jwt::Keyring::from_single_key(
        config.jwt_signing_key.expose(),
        config.jwt_lifetime_days,
    );
    let (token, _claims) = keyring.mint(admin.id, None).expect("mint token");

    for scheme in ["bearer", "BEARER", "BeArEr"] {
        let response = app
            .clone()
            .oneshot(v1_request_with_authorization(
                "/v1/app-passwords",
                &cookie,
                &format!("{scheme} {token}"),
                &format!(r#"{{"name":"{scheme}"}}"#),
            ))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            axum::http::StatusCode::CREATED,
            "scheme {scheme:?} is a bearer credential"
        );
    }

    for authorization in ["Basic b2xhOmh1bnRlcjI=", "Bearer", "garbage"] {
        let response = app
            .clone()
            .oneshot(v1_request_with_authorization(
                "/v1/app-passwords",
                &cookie,
                authorization,
                r#"{"name":"nope"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            axum::http::StatusCode::UNAUTHORIZED,
            "Authorization {authorization:?} must not fall back to the cookie"
        );
    }
    assert_eq!(app_password_count(&db.pool).await, 3);
}

/// `/admin` uses the same method rule as `/v1`: a method outside
/// GET/HEAD/OPTIONS/TRACE is state-changing even if nothing routes it, so it
/// is refused for want of a token rather than passed on as "safe".
#[tokio::test]
async fn admin_treats_unusual_methods_as_state_changing() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "pia", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;
    let (cookie, _csrf) = browser_login(&app, "pia", "hunter2hunter2").await;

    for method in ["PROPPATCH", "FOO"] {
        let request = axum::http::Request::builder()
            .method(method)
            .uri("/admin")
            .header(axum::http::header::COOKIE, &cookie)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(
            response.status(),
            axum::http::StatusCode::FORBIDDEN,
            "{method} without a token must be a CSRF rejection"
        );
    }
}

/// The CSRF guard on `POST /v1/tokens` runs before the JSON body is parsed:
/// a forged HTML form POST riding the cookie is a CSRF failure (403), not an
/// unsupported body (415).
#[tokio::test]
async fn forged_form_post_to_tokens_is_a_csrf_rejection() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "rex", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;
    let (cookie, _csrf) = browser_login(&app, "rex", "hunter2hunter2").await;

    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/tokens")
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(axum::http::header::COOKIE, &cookie)
        .body(axum::body::Body::from("org="))
        .unwrap();
    let response = app.oneshot(with_peer_ip(request)).await.unwrap();
    assert_csrf_rejection(response).await;
}

/// A client that logs in by POSTing `/admin/login` directly, without ever
/// loading an `/admin` page, has no CSRF token. Any cookie-authenticated
/// `/v1` response hands it one, so a GET before the first write is enough.
#[tokio::test]
async fn a_v1_get_hands_a_fresh_session_its_csrf_cookie() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "sam", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;

    // Log in with a bare POST: no login page, so no token yet.
    let login = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/login")
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(axum::body::Body::from(
            "username=sam&password=hunter2hunter2",
        ))
        .unwrap();
    let response = app.clone().oneshot(with_peer_ip(login)).await.unwrap();
    assert!(response.status().is_redirection(), "login should succeed");
    let session = set_cookie_value(&response, "lied_session").expect("session cookie");
    let session_cookie = format!("lied_session={session}");

    // The first write cannot succeed: there is no token to send.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/app-passwords",
            Some(&session_cookie),
            None,
            None,
            r#"{"name":"too-early"}"#,
        ))
        .await
        .unwrap();
    assert_csrf_rejection(response).await;

    // A GET carries the readable cookie back.
    let response = app
        .clone()
        .oneshot(v1_request(
            "GET",
            "/v1/instruments",
            Some(&session_cookie),
            None,
            None,
            "",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let csrf = set_cookie_value(&response, "lied_csrf")
        .expect("a cookie-authenticated /v1 response sets lied_csrf");

    // Presenting the current token in the cookie, nothing is re-issued.
    let both = format!("{session_cookie}; lied_csrf={csrf}");
    let response = app
        .clone()
        .oneshot(v1_request(
            "GET",
            "/v1/instruments",
            Some(&both),
            None,
            None,
            "",
        ))
        .await
        .unwrap();
    assert_eq!(set_cookie_value(&response, "lied_csrf"), None);

    // With that token the write goes through.
    let response = app
        .clone()
        .oneshot(v1_request(
            "POST",
            "/v1/app-passwords",
            Some(&both),
            Some(&csrf),
            None,
            r#"{"name":"ipad"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);
}

/// Unauthenticated and bearer requests are not handed a CSRF cookie: there
/// is no cookie session for it to protect.
#[tokio::test]
async fn non_cookie_v1_requests_get_no_csrf_cookie() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "tom", "hunter2hunter2").await;
    let app = build_test_app(db.pool.clone()).await;

    let config = test_config();
    let keyring = auth::jwt::Keyring::from_single_key(
        config.jwt_signing_key.expose(),
        config.jwt_lifetime_days,
    );
    let (token, _claims) = keyring.mint(admin.id, None).expect("mint token");

    for bearer in [None, Some(token.as_str())] {
        let response = app
            .clone()
            .oneshot(v1_request("GET", "/v1/instruments", None, None, bearer, ""))
            .await
            .unwrap();
        assert_eq!(set_cookie_value(&response, "lied_csrf"), None);
    }
}

/// Issue #149: GNU Terry Pratchett. Every tree passes the name on, whatever
/// the answer.
#[tokio::test]
async fn every_response_carries_the_clacks_overhead() {
    let db = TestDb::create_and_migrate().await;
    let app = build_test_app(db.pool.clone()).await;
    for (method, uri, status) in [
        ("GET", "/healthz", 200),
        ("GET", "/admin/login", 200),
        ("GET", "/admin/app-passwords", 303),
        ("GET", "/v1/me", 401),
        ("PROPFIND", "/my-parts/", 401),
        ("DELETE", "/healthz", 405),
        ("GET", "/no-such-page", 404),
    ] {
        let request = with_peer_ip(
            axum::http::Request::builder()
                .method(method)
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap(),
        );
        let response = app.clone().oneshot(request).await.expect("request runs");
        assert_eq!(response.status().as_u16(), status, "{method} {uri}");
        assert_eq!(
            response.headers()["x-clacks-overhead"],
            "GNU Terry Pratchett",
            "{method} {uri}"
        );
    }
}

/// Issue #150: on `/v1`, `DELETE` revokes an active app password and removes a
/// revoked one.
#[tokio::test]
async fn deleting_an_app_password_twice_revokes_then_removes_it() {
    let db = TestDb::create_and_migrate().await;
    let anna = bootstrap_admin(&db.pool, "anna", "correct horse battery staple").await;
    let bert = bootstrap_admin(&db.pool, "bert", "correct horse battery staple").await;
    let state = test_state(db.pool.clone(), test_config());
    let token_of = |id| state.jwt_keyring.mint(id, None).expect("token").0;
    let (annas, berts) = (token_of(anna.id), token_of(bert.id));
    let app = lied::routes::build_router(state);
    let (phone, _) = lied::domain::app_password::issue(&db.pool, anna.id, "phone")
        .await
        .expect("issue");
    let uri = format!("/v1/app-passwords/{}", phone.id);
    let delete = |token: &str| {
        let request = axum::http::Request::builder()
            .method("DELETE")
            .uri(&uri)
            .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
            .body(axum::body::Body::empty())
            .unwrap();
        let app = app.clone();
        async move {
            app.oneshot(with_peer_ip(request))
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    let revoked = || async {
        let list = lied::domain::app_password::list_for_user(&db.pool, anna.id).await;
        let list = list.unwrap();
        list.first().map(|p| p.revoked_at.is_some())
    };
    assert_eq!(delete(&berts).await, 404);
    assert_eq!(delete(&annas).await, 204);
    assert_eq!(revoked().await, Some(true));
    assert_eq!(delete(&berts).await, 404);
    assert_eq!(revoked().await, Some(true));
    assert_eq!(delete(&annas).await, 204);
    assert_eq!(revoked().await, None);
    assert_eq!(delete(&annas).await, 404);

    let payload: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM audit_log WHERE action = 'auth.app_password_deleted'",
    )
    .fetch_one(&db.pool)
    .await
    .expect("one audit row");
    assert_eq!(
        payload,
        serde_json::json!({ "name": "phone", "prefix": phone.prefix })
    );
}

async fn json_call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    let mut request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("x-forwarded-for", "192.0.2.7");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(body) => {
            request = request.header("content-type", "application/json");
            axum::body::Body::from(body.to_string())
        }
        None => axum::body::Body::empty(),
    };
    let request = with_peer_ip(request.body(body).unwrap());
    let response = app.clone().oneshot(request).await.expect("request runs");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn log_in(app: &axum::Router, username: &str, password: &str) -> (u16, serde_json::Value) {
    let body = serde_json::json!({ "username": username, "password": password });
    json_call(app, "POST", "/v1/tokens", None, Some(body)).await
}

/// Issue #147: an app password gets a short-lived device token, the account
/// password a full one as before, and a revoked app password none.
#[tokio::test]
async fn an_app_password_gets_a_device_token() {
    let db = TestDb::create_and_migrate().await;
    let anna = bootstrap_admin(&db.pool, "anna", "correct horse battery staple").await;
    // Nothing keeps an account password from looking like an app password.
    bootstrap_admin(&db.pool, "bert", "lied_correct horse battery").await;
    let (phone, secret) = lied::domain::app_password::issue(&db.pool, anna.id, "phone")
        .await
        .expect("issue");
    let app = build_test_app(db.pool.clone()).await;

    let (status, token) = log_in(&app, "anna", &secret).await;
    assert_eq!((status, &token["scope"]), (200, &"device".into()));
    let expires: chrono::DateTime<chrono::Utc> =
        token["expiresAt"].as_str().unwrap().parse().unwrap();
    let minutes = (expires - chrono::Utc::now()).num_minutes();
    assert!((58..=60).contains(&minutes), "{minutes} minutes");
    let payload: serde_json::Value =
        sqlx::query_scalar("SELECT payload FROM audit_log WHERE action = 'auth.token_minted'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(payload["scope"], "device");
    assert_eq!(payload["appPasswordId"], phone.id.to_string());
    let listed = lied::domain::app_password::list_for_user(&db.pool, anna.id).await;
    assert!(listed.unwrap()[0].last_used_at.is_some());

    let device = token["token"].as_str().unwrap();
    let (status, me) = json_call(&app, "GET", "/v1/me", Some(device), None).await;
    assert_eq!((status, &me["user"]["username"]), (200, &"anna".into()));

    for (user, password) in [
        ("anna", "correct horse battery staple"),
        ("bert", "lied_correct horse battery"),
    ] {
        let (status, token) = log_in(&app, user, password).await;
        assert_eq!((status, &token["scope"]), (200, &"full".into()));
        let token = token["token"].as_str().unwrap();
        let (status, _) = json_call(&app, "GET", "/v1/instruments", Some(token), None).await;
        assert_eq!(status, 200);
    }

    lied::domain::app_password::revoke(&db.pool, phone.id, anna.id)
        .await
        .unwrap();
    assert_eq!(log_in(&app, "anna", &secret).await.0, 401);
}

/// Issue #147: whatever `/v1` offers, now or later, is closed to a device
/// token unless `DEVICE_OPERATIONS` opens it. The user is a system admin, so
/// nothing but the token stands in the way.
#[tokio::test]
async fn a_device_token_reaches_only_the_allowed_operations() {
    let db = TestDb::create_and_migrate().await;
    let anna = bootstrap_admin(&db.pool, "anna", "correct horse battery staple").await;
    let (_, secret) = lied::domain::app_password::issue(&db.pool, anna.id, "phone")
        .await
        .expect("issue");
    let app = build_test_app(db.pool.clone()).await;
    let (_, token) = log_in(&app, "anna", &secret).await;
    let device = token["token"].as_str().unwrap();

    let (_, api) = json_call(&app, "GET", "/openapi.json", None, None).await;
    let (mut allowed, mut refused) = (Vec::new(), 0);
    for (path, item) in api["paths"].as_object().unwrap() {
        let uri = path
            .split('/')
            .map(|segment| match segment.starts_with('{') {
                true => Uuid::now_v7().to_string(),
                false => segment.to_string(),
            })
            .collect::<Vec<_>>()
            .join("/");
        for method in ["get", "put", "post", "delete", "patch"] {
            if item.get(method).is_none() {
                continue;
            }
            let method = method.to_uppercase();
            let (status, body) = json_call(&app, &method, &uri, Some(device), None).await;
            if body["type"] == "https://lied/errors/device-token-not-allowed" {
                assert_eq!(status, 403);
                refused += 1;
            } else {
                allowed.push(format!("{method} {path} {status}"));
            }
        }
    }
    allowed.sort();
    assert_eq!(
        allowed,
        [
            // Open to everyone.
            "GET /v1 200",
            "GET /v1/me 200",
            "GET /v1/me/parts 200",
            // Not a part of theirs.
            "GET /v1/orgs/{orgId}/arrangements/{arrangementId}/voices/{voiceId}/files/{fileId} 403",
            // Takes no bearer token at all.
            "POST /v1/tokens 415",
        ]
    );
    assert!(refused > 80, "{refused}");
    let empty = Some(serde_json::json!({}));
    let (status, _) = json_call(&app, "POST", "/v1/tokens", Some(device), empty).await;
    assert_eq!(status, 401);
    // HEAD is a GET; anything else on an allowed path is not.
    assert_eq!(
        json_call(&app, "HEAD", "/v1/me", Some(device), None)
            .await
            .0,
        200
    );
}

/// Issue #147: a failed login for a token says why in the audit log only.
#[tokio::test]
async fn a_failed_token_login_is_audited_with_its_reason() {
    let db = TestDb::create_and_migrate().await;
    let anna = bootstrap_admin(&db.pool, "anna", "correct horse battery staple").await;
    let (old, revoked) = lied::domain::app_password::issue(&db.pool, anna.id, "phone")
        .await
        .expect("issue");
    lied::domain::app_password::revoke(&db.pool, old.id, anna.id)
        .await
        .unwrap();
    let app = build_test_app(db.pool.clone()).await;
    let attempts = [
        ("anna", "wrong", Some("anna"), "wrong_password"),
        ("anna", "lied_wrong", Some("anna"), "wrong_app_password"),
        ("anna", revoked.as_str(), Some("anna"), "revoked"),
        // Not a database error, which would tell that anna exists.
        ("anna", "lied_\0", Some("anna"), "wrong_app_password"),
        // Not the name that was sent: it may be a password in the wrong field.
        (revoked.as_str(), "anna", None, "unknown_user"),
        ("an\0na", "x", None, "unknown_user"),
    ];
    for (username, password, ..) in &attempts {
        assert_eq!(log_in(&app, username, password).await.0, 401);
    }
    let recorded = login_failures(&db.pool).await;
    assert_eq!(recorded.len(), attempts.len(), "{recorded:?}");
    for ((actor, payload), (.., username, reason)) in recorded.iter().zip(&attempts) {
        assert_eq!(
            *payload,
            serde_json::json!({
                "username": username,
                "via": "token_mint",
                "address": "192.0.2.7",
                "peer": "127.0.0.1",
                "reason": reason,
            })
        );
        assert_eq!(*actor, username.map(|_| anna.id));
    }
}
