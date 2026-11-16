//! Integration tests for issue #5 (Org/User/Membership management):
//! system-admin-only org/user provisioning, owner-managed memberships,
//! authorization gating (musician -> 403 on a manage-members route),
//! the last-owner invariant, pagination/sort/filter incl. 400 on an
//! unknown field, ETag/`If-Match` optimistic concurrency, and that every
//! write produces an audit-log row.
//!
//! Follows the exact fixture/test-app pattern established in `tests/auth.rs`
//! (issue #4): a fresh ephemeral Postgres per test via `testcontainers`, the
//! real axum router via `lied::routes::build_router`, requests driven with
//! `tower::ServiceExt::oneshot`.

use std::net::SocketAddr;
use std::sync::Arc;

use lied::auth;
use lied::config::{AppConfig, Secret};
use lied::domain::{membership, organization, user};
use lied::state::AppState;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::postgres::Postgres;
use tower::ServiceExt;
use uuid::Uuid;

struct TestDb {
    _container: ContainerAsync<Postgres>,
    pool: PgPool,
}

impl TestDb {
    async fn create_and_migrate() -> Self {
        let container = Postgres::default()
            .with_tag("16-alpine")
            .start()
            .await
            .expect("failed to start postgres container");

        let host = container.get_host().await.expect("container host");
        let port = container
            .get_host_port_ipv4(5432)
            .await
            .expect("container port");
        let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");

        let pool = PgPoolOptions::new()
            .max_connections(5)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect(&url)
            .await
            .expect("failed to connect to container postgres");

        sqlx::migrate!("../migrations")
            .run(&pool)
            .await
            .expect("migrations should apply cleanly");

        Self {
            _container: container,
            pool,
        }
    }
}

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
        jwt_signing_key: Secret::from("test-signing-key-material-for-org-tests".to_string()),
        jwt_lifetime_days: 30,
        max_upload_bytes: 1,
        // Realistic non-upload body cap (prod default): the CSRF middleware
        // buffers urlencoded form bodies up to this size to read the token.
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

async fn build_test_app(pool: PgPool) -> (axum::Router, AppState) {
    let config = test_config();
    let state = test_state(pool, config);
    (lied::routes::build_router(state.clone()), state)
}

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

/// Create a plain (non-admin) user directly via the domain layer, bypassing
/// the `/v1` system-admin-gated endpoint — needed to set up musician/owner
/// fixtures without depending on the very endpoint under test.
async fn create_plain_user(pool: &PgPool, username: &str, password: &str) -> user::User {
    let hash = auth::password::hash_password(password).expect("hash password");
    let id = Uuid::now_v7();
    let slug = user::slugify(username);
    user::create(
        pool,
        id,
        &slug,
        username,
        None,
        Some(&hash),
        username,
        false,
        None,
    )
    .await
    .expect("create user")
}

async fn create_org(pool: &PgPool, name: &str) -> organization::Organization {
    let id = Uuid::now_v7();
    let slug = organization::slugify(name);
    organization::create(pool, id, name, &slug, None)
        .await
        .expect("create org")
}

async fn add_member(
    pool: &PgPool,
    org_id: Uuid,
    user_id: Uuid,
    role: membership::Role,
) -> membership::Membership {
    let id = Uuid::now_v7();
    membership::create(
        pool,
        id,
        user_id,
        org_id,
        membership::MembershipFields {
            role,
            instrument_ids: &[],
            is_principal: false,
            principal_instrument_ids: &[],
        },
        None,
    )
    .await
    .expect("create membership")
}

fn mint_token(state: &AppState, user_id: Uuid) -> String {
    let (token, _claims) = state.jwt_keyring.mint(user_id, None).expect("mint token");
    token
}

fn bearer_request(method: &str, uri: &str, token: &str) -> axum::http::request::Builder {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"))
}

async fn body_json(response: axum::response::Response) -> serde_json::Value {
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

// ---------------------------------------------------------------------------
// System-admin-only provisioning: orgs and users.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn system_admin_can_create_an_organization() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("POST", "/v1/orgs", &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(r#"{"name":"Vienna Philharmonic"}"#))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);

    let json = body_json(response).await;
    assert_eq!(json["name"], "Vienna Philharmonic");
    assert_eq!(json["slug"], "vienna-philharmonic");

    let audit_count: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) FROM audit_log WHERE action = 'organization.create'"#
    )
    .fetch_one(&db.pool)
    .await
    .unwrap()
    .unwrap_or(0);
    assert_eq!(audit_count, 1, "org creation should be audited");
}

#[tokio::test]
async fn non_admin_cannot_create_an_organization() {
    let db = TestDb::create_and_migrate().await;
    let plain = create_plain_user(&db.pool, "alice", "correct horse battery staple").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, plain.id);

    let request = bearer_request("POST", "/v1/orgs", &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(r#"{"name":"Some Org"}"#))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn system_admin_can_create_a_user() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("POST", "/v1/users", &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(
            r#"{"username":"newbie","displayName":"New Bie","password":"correct horse battery staple"}"#,
        ))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);

    let audit_count: i64 =
        sqlx::query_scalar!(r#"SELECT count(*) FROM audit_log WHERE action = 'user.create'"#)
            .fetch_one(&db.pool)
            .await
            .unwrap()
            .unwrap_or(0);
    assert_eq!(audit_count, 1, "user creation should be audited");
}

#[tokio::test]
async fn non_admin_cannot_create_or_list_users() {
    let db = TestDb::create_and_migrate().await;
    let plain = create_plain_user(&db.pool, "bob", "correct horse battery staple").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, plain.id);

    let request = bearer_request("GET", "/v1/users", &token)
        .body(axum::body::Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn system_admin_can_delete_an_organization_with_if_match() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Disbandment Orchestra").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let etag = lied::listing::etag_for(org.updated_at);

    let request = bearer_request("DELETE", &format!("/v1/orgs/{}", org.id), &token)
        .header(axum::http::header::IF_MATCH, etag)
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::NO_CONTENT);

    let still_exists = organization::find_by_id(&db.pool, org.id).await.unwrap();
    assert!(still_exists.is_none());

    let audit_count: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) FROM audit_log WHERE action = 'organization.delete'"#
    )
    .fetch_one(&db.pool)
    .await
    .unwrap()
    .unwrap_or(0);
    assert_eq!(audit_count, 1, "org deletion should be audited");

    // docs/design.md (Organization "Not cascaded"): audit rows are "retained with
    // their org_id ... after the org is gone". The org_id must persist verbatim
    // on the forensic row — NOT be nulled (which would also conflate it with an
    // instance-wide event, where org_id IS NULL by design).
    let retained_org_id: Option<Uuid> =
        sqlx::query_scalar!(r#"SELECT org_id FROM audit_log WHERE action = 'organization.delete'"#)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        retained_org_id,
        Some(org.id),
        "org_id must be retained on the audit row after the org is hard-deleted, not nulled"
    );
}

// ---------------------------------------------------------------------------
// Owner manages members; musician is forbidden from manage routes.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn owner_can_add_a_member() {
    let db = TestDb::create_and_migrate().await;
    let owner_user = create_plain_user(&db.pool, "owner1", "correct horse battery staple").await;
    let new_member = create_plain_user(&db.pool, "newmember", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Owner Org").await;
    add_member(&db.pool, org.id, owner_user.id, membership::Role::Owner).await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, owner_user.id);

    let request = bearer_request("POST", &format!("/v1/orgs/{}/members", org.id), &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(format!(
            r#"{{"userId":"{}","role":"musician"}}"#,
            new_member.id
        )))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);

    let audit_count: i64 =
        sqlx::query_scalar!(r#"SELECT count(*) FROM audit_log WHERE action = 'membership.create'"#)
            .fetch_one(&db.pool)
            .await
            .unwrap()
            .unwrap_or(0);
    assert_eq!(audit_count, 1, "membership creation should be audited");
}

#[tokio::test]
async fn musician_gets_403_on_manage_members_route() {
    let db = TestDb::create_and_migrate().await;
    let owner_user = create_plain_user(&db.pool, "owner2", "correct horse battery staple").await;
    let musician_user =
        create_plain_user(&db.pool, "musician1", "correct horse battery staple").await;
    let target_user = create_plain_user(&db.pool, "target1", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Musician Org").await;
    add_member(&db.pool, org.id, owner_user.id, membership::Role::Owner).await;
    add_member(
        &db.pool,
        org.id,
        musician_user.id,
        membership::Role::Musician,
    )
    .await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, musician_user.id);

    let request = bearer_request("POST", &format!("/v1/orgs/{}/members", org.id), &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(format!(
            r#"{{"userId":"{}","role":"musician"}}"#,
            target_user.id
        )))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn musician_can_still_read_the_roster() {
    let db = TestDb::create_and_migrate().await;
    let owner_user = create_plain_user(&db.pool, "owner3", "correct horse battery staple").await;
    let musician_user =
        create_plain_user(&db.pool, "musician2", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Readable Org").await;
    add_member(&db.pool, org.id, owner_user.id, membership::Role::Owner).await;
    add_member(
        &db.pool,
        org.id,
        musician_user.id,
        membership::Role::Musician,
    )
    .await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, musician_user.id);

    let request = bearer_request("GET", &format!("/v1/orgs/{}/members", org.id), &token)
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn outsider_cannot_read_a_roster_for_an_org_they_are_not_in() {
    let db = TestDb::create_and_migrate().await;
    let owner_user = create_plain_user(&db.pool, "owner4", "correct horse battery staple").await;
    let outsider = create_plain_user(&db.pool, "outsider1", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Private Org").await;
    add_member(&db.pool, org.id, owner_user.id, membership::Role::Owner).await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, outsider.id);

    let request = bearer_request("GET", &format!("/v1/orgs/{}/members", org.id), &token)
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
}

// ---------------------------------------------------------------------------
// Last-owner invariant.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn demoting_the_last_owner_is_rejected_with_409() {
    let db = TestDb::create_and_migrate().await;
    let owner_user = create_plain_user(&db.pool, "soleowner", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Sole Owner Org").await;
    let owner_membership =
        add_member(&db.pool, org.id, owner_user.id, membership::Role::Owner).await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, owner_user.id);

    let etag = lied::listing::etag_for(owner_membership.updated_at);
    let request = bearer_request(
        "PATCH",
        &format!("/v1/orgs/{}/members/{}", org.id, owner_membership.id),
        &token,
    )
    .header(axum::http::header::CONTENT_TYPE, "application/json")
    .header(axum::http::header::IF_MATCH, etag)
    .body(axum::body::Body::from(r#"{"role":"musician"}"#))
    .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
}

#[tokio::test]
async fn removing_the_last_owner_is_rejected_with_409() {
    let db = TestDb::create_and_migrate().await;
    let owner_user =
        create_plain_user(&db.pool, "soleowner2", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Sole Owner Org 2").await;
    let owner_membership =
        add_member(&db.pool, org.id, owner_user.id, membership::Role::Owner).await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, owner_user.id);

    let etag = lied::listing::etag_for(owner_membership.updated_at);
    let request = bearer_request(
        "DELETE",
        &format!("/v1/orgs/{}/members/{}", org.id, owner_membership.id),
        &token,
    )
    .header(axum::http::header::IF_MATCH, etag)
    .body(axum::body::Body::empty())
    .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
}

#[tokio::test]
async fn demoting_one_of_two_owners_succeeds() {
    let db = TestDb::create_and_migrate().await;
    let owner_a = create_plain_user(&db.pool, "ownera", "correct horse battery staple").await;
    let owner_b = create_plain_user(&db.pool, "ownerb", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Two Owner Org").await;
    let membership_a = add_member(&db.pool, org.id, owner_a.id, membership::Role::Owner).await;
    add_member(&db.pool, org.id, owner_b.id, membership::Role::Owner).await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, owner_a.id);

    let etag = lied::listing::etag_for(membership_a.updated_at);
    let request = bearer_request(
        "PATCH",
        &format!("/v1/orgs/{}/members/{}", org.id, membership_a.id),
        &token,
    )
    .header(axum::http::header::CONTENT_TYPE, "application/json")
    .header(axum::http::header::IF_MATCH, etag)
    .body(axum::body::Body::from(r#"{"role":"musician"}"#))
    .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let role_change_count: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) FROM audit_log WHERE action = 'membership.role_change'"#
    )
    .fetch_one(&db.pool)
    .await
    .unwrap()
    .unwrap_or(0);
    assert_eq!(role_change_count, 1, "the role change should be audited");
}

// ---------------------------------------------------------------------------
// Pagination, sort, filter.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_orgs_paginates_and_sorts() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    create_org(&db.pool, "Alpha Orchestra").await;
    create_org(&db.pool, "Beta Band").await;
    create_org(&db.pool, "Gamma Group").await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("GET", "/v1/orgs?limit=2&offset=0&sort=name:desc", &token)
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let json = body_json(response).await;
    assert_eq!(json["total"], 3);
    assert_eq!(json["limit"], 2);
    assert_eq!(json["items"][0]["name"], "Gamma Group");
    assert_eq!(json["items"][1]["name"], "Beta Band");
}

#[tokio::test]
async fn list_orgs_rejects_unknown_sort_field_with_400() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("GET", "/v1/orgs?sort=password_hash:asc", &token)
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn list_orgs_rejects_unknown_filter_field_with_400() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("GET", "/v1/orgs?filter[is_system_admin]=true", &token)
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
}

/// #69: filters are decoded by the same pass as the other query
/// parameters. A filter key without `=` used to be dropped by the separate
/// filter decoder, so an unknown one was silently ignored (200, unfiltered)
/// instead of refused; and a filter given twice silently kept the last value.
#[tokio::test]
async fn list_filters_decode_like_the_other_query_parameters() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    for (uri, field) in [
        // #126: an undeclared filter is refused before the handler, naming
        // the key itself.
        (
            "/v1/orgs?filter[is_system_admin]",
            "filter[is_system_admin]",
        ),
        ("/v1/orgs?filter%5Bbogus%5D&limit=5", "filter[bogus]"),
        ("/v1/orgs?filter[name]=a&filter%5Bname%5D=b", "filter[name]"),
    ] {
        let request = bearer_request("GET", uri, &token)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(
            response.status(),
            axum::http::StatusCode::BAD_REQUEST,
            "{uri}"
        );
        let body = body_json(response).await;
        assert!(body["errors"].get(field).is_some(), "{uri}: {body}");
    }

    // A known filter without `=` is an empty one, which means "no filter",
    // as `filter[name]=` always did.
    create_org(&db.pool, "Stadtkapelle").await;
    let request = bearer_request("GET", "/v1/orgs?filter[name]", &token)
        .body(axum::body::Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(body_json(response).await["total"], 1);
}

#[tokio::test]
async fn list_orgs_filters_by_name() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    create_org(&db.pool, "Vienna Philharmonic").await;
    create_org(&db.pool, "Berlin Philharmonic").await;
    create_org(&db.pool, "Local Band").await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("GET", "/v1/orgs?filter[name]=Philharmonic", &token)
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let json = body_json(response).await;
    assert_eq!(json["total"], 2);
}

// ---------------------------------------------------------------------------
// ETag / If-Match optimistic concurrency.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn get_org_returns_an_etag_header() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Etag Org").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("GET", &format!("/v1/orgs/{}", org.id), &token)
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert!(response.headers().get(axum::http::header::ETAG).is_some());
}

#[tokio::test]
async fn patch_org_with_stale_if_match_returns_412() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Stale Org").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("PATCH", &format!("/v1/orgs/{}", org.id), &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(axum::http::header::IF_MATCH, "\"1\"")
        .body(axum::body::Body::from(r#"{"name":"Renamed Org"}"#))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::PRECONDITION_FAILED
    );
}

#[tokio::test]
async fn patch_org_without_if_match_returns_428() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let org = create_org(&db.pool, "No If-Match Org").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let request = bearer_request("PATCH", &format!("/v1/orgs/{}", org.id), &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(r#"{"name":"Renamed Org"}"#))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::PRECONDITION_REQUIRED
    );
}

#[tokio::test]
async fn patch_org_with_correct_if_match_succeeds_and_audits() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Correct Etag Org").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);

    let etag = lied::listing::etag_for(org.updated_at);
    let request = bearer_request("PATCH", &format!("/v1/orgs/{}", org.id), &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(axum::http::header::IF_MATCH, etag)
        .body(axum::body::Body::from(r#"{"name":"Renamed Org"}"#))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::OK);

    let json = body_json(response).await;
    assert_eq!(json["name"], "Renamed Org");

    let audit_count: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) FROM audit_log WHERE action = 'organization.update'"#
    )
    .fetch_one(&db.pool)
    .await
    .unwrap()
    .unwrap_or(0);
    assert_eq!(audit_count, 1, "org update should be audited");
}

// ---------------------------------------------------------------------------
// Membership validation: unknown instrument id, principal-not-subset.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn creating_a_member_with_unknown_instrument_id_returns_400() {
    let db = TestDb::create_and_migrate().await;
    let owner_user = create_plain_user(&db.pool, "owner5", "correct horse battery staple").await;
    let target = create_plain_user(&db.pool, "target5", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Instrument Org").await;
    add_member(&db.pool, org.id, owner_user.id, membership::Role::Owner).await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, owner_user.id);

    let bogus_instrument_id = Uuid::now_v7();
    let request = bearer_request("POST", &format!("/v1/orgs/{}/members", org.id), &token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(format!(
            r#"{{"userId":"{}","role":"musician","instrumentIds":["{}"]}}"#,
            target.id, bogus_instrument_id
        )))
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
}

// ---------------------------------------------------------------------------
// Authorization helper unit-level smoke test through the real router:
// missing/garbage bearer credentials on a member-management route are 401,
// not 403/500 (the auth boundary runs before the role check).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn missing_credentials_on_members_route_returns_401() {
    let db = TestDb::create_and_migrate().await;
    let org = create_org(&db.pool, "No Creds Org").await;
    let (app, _state) = build_test_app(db.pool.clone()).await;

    let request = axum::http::Request::builder()
        .method("GET")
        .uri(format!("/v1/orgs/{}/members", org.id))
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
}

// ---------------------------------------------------------------------------
// Issue #15: the /admin HTMX UI must actually work in a real browser. These
// drive the composed `build_router` through the session-cookie + CSRF +
// hx-boost path a browser uses — the path the bearer-token tests above never
// touched, which is exactly why the three browser-only defects merged green.
// ---------------------------------------------------------------------------

/// Attach a `ConnectInfo<SocketAddr>` so the login rate-limiter's
/// `SmartIpKeyExtractor` can resolve a client IP under `oneshot` (production
/// wires it via `into_make_service_with_connect_info`; `oneshot` does not, so
/// `POST /admin/login` would otherwise 500 before reaching the handler).
fn with_peer_ip<B>(mut request: axum::http::Request<B>) -> axum::http::Request<B> {
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            9000,
        ))));
    request
}

/// Read a `Set-Cookie` value by name from a response (the first `name=value`
/// segment, before the attributes).
fn cookie_value(response: &axum::response::Response, name: &str) -> Option<String> {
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

/// Drive the real `/admin/login` form flow exactly as a browser would and
/// return `(session_cookie, csrf_token)` for authenticating later admin
/// requests. Asserts the post-login redirect targets the slash-less `/admin`
/// (issue #15 bug 2 regression).
async fn admin_login(app: &axum::Router, username: &str, password: &str) -> (String, String) {
    // 1. GET the login page: establishes the anon session + readable csrf cookie.
    let get = axum::http::Request::builder()
        .method("GET")
        .uri("/admin/login")
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(get).await.expect("login page");
    let anon_session = cookie_value(&resp, "lied_session").expect("anon session cookie");
    let csrf = cookie_value(&resp, "lied_csrf").expect("csrf cookie");

    // 2. POST the form carrying that session (login is CSRF-exempt by design).
    let post = with_peer_ip(
        axum::http::Request::builder()
            .method("POST")
            .uri("/admin/login")
            .header(
                axum::http::header::COOKIE,
                format!("lied_session={anon_session}; lied_csrf={csrf}"),
            )
            .header(
                axum::http::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(axum::body::Body::from(format!(
                "username={username}&password={password}"
            )))
            .unwrap(),
    );
    let resp = app.clone().oneshot(post).await.expect("login submit");
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::SEE_OTHER,
        "login should redirect on success"
    );
    assert_eq!(
        resp.headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/admin"),
        "login must redirect to the slash-less /admin (issue #15 bug 2)"
    );
    // The session id is cycled on login (fixation defense) — use the new one.
    let session = cookie_value(&resp, "lied_session").unwrap_or(anon_session);
    (session, csrf)
}

#[tokio::test]
async fn unmatched_path_returns_404_not_a_webdav_basic_challenge() {
    // Bug 1: the WebDAV Basic-auth challenge must not leak onto the app-wide
    // fallback. An unmatched path (here, a browser's favicon probe) must be a
    // clean 404, never `401 WWW-Authenticate: Basic`.
    let db = TestDb::create_and_migrate().await;
    let (app, _state) = build_test_app(db.pool.clone()).await;

    let request = axum::http::Request::builder()
        .method("GET")
        .uri("/favicon.ico")
        .body(axum::body::Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.expect("request should run");
    assert_eq!(response.status(), axum::http::StatusCode::NOT_FOUND);
    assert!(
        response
            .headers()
            .get(axum::http::header::WWW_AUTHENTICATE)
            .is_none(),
        "an unmatched path must not emit a WWW-Authenticate: Basic challenge (issue #15 bug 1)"
    );
}

#[tokio::test]
async fn admin_login_redirects_to_slashless_admin_and_home_is_authed() {
    // Bug 2: `nest(\"/admin\")` matches `/admin` but not `/admin/`; the login
    // redirect must therefore target `/admin`, which must render when authed.
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "admin", "hunter2hunter2").await;
    let (app, _state) = build_test_app(db.pool.clone()).await;

    // admin_login asserts the redirect Location is exactly "/admin".
    let (session, _csrf) = admin_login(&app, "admin", "hunter2hunter2").await;

    let home = axum::http::Request::builder()
        .method("GET")
        .uri("/admin")
        .header(
            axum::http::header::COOKIE,
            format!("lied_session={session}"),
        )
        .body(axum::body::Body::empty())
        .unwrap();
    let response = app.oneshot(home).await.expect("request should run");
    assert_eq!(
        response.status(),
        axum::http::StatusCode::OK,
        "/admin must serve the home page for an authed user (issue #15 bug 2)"
    );
}

#[tokio::test]
async fn admin_writes_are_csrf_protected_via_form_field() {
    // Bug 3 (revised): the admin UI must not depend on client-side JS for CSRF.
    // Every form embeds a hidden `csrf_token` field validated server-side. A
    // native form POST carrying that field — exactly what a browser submits,
    // no JS involved — must succeed; one without it (and without the HX-CSRF
    // header) must be rejected. This is the path the earlier hx-boost/JS hook
    // tests could never actually exercise.
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "admin", "hunter2hunter2").await;
    let (app, _state) = build_test_app(db.pool.clone()).await;
    let (session, csrf) = admin_login(&app, "admin", "hunter2hunter2").await;
    let cookie = format!("lied_session={session}; lied_csrf={csrf}");

    // The rendered form must embed the hidden CSRF field.
    let list = axum::http::Request::builder()
        .method("GET")
        .uri("/admin/orgs")
        .header(axum::http::header::COOKIE, &cookie)
        .body(axum::body::Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(list).await.expect("orgs page");
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let html = String::from_utf8(
        axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        html.contains(r#"name="csrf_token""#),
        "admin forms must embed a hidden csrf_token field (issue #15 bug 3)"
    );

    // A native <form> POST carrying the csrf_token field — what the browser
    // actually sends, with NO HX-CSRF header and no JavaScript — must succeed.
    let create = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/orgs")
        .header(axum::http::header::COOKIE, &cookie)
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(axum::body::Body::from(format!(
            "name=Field Protected Orchestra&csrf_token={csrf}"
        )))
        .unwrap();
    let resp = app
        .clone()
        .oneshot(create)
        .await
        .expect("create org via field");
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::SEE_OTHER,
        "a native form POST carrying the csrf_token field must succeed, not 403 (issue #15 bug 3)"
    );

    // The HX-CSRF header path still works (programmatic / future htmx clients).
    let create_header = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/orgs")
        .header(axum::http::header::COOKIE, &cookie)
        .header("HX-CSRF", &csrf)
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(axum::body::Body::from("name=Header Protected Orchestra"))
        .unwrap();
    let resp = app
        .clone()
        .oneshot(create_header)
        .await
        .expect("create org via header");
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::SEE_OTHER,
        "the HX-CSRF header path must still work"
    );

    // Neither the field nor the header → rejected.
    let create_none = axum::http::Request::builder()
        .method("POST")
        .uri("/admin/orgs")
        .header(axum::http::header::COOKIE, &cookie)
        .header(
            axum::http::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(axum::body::Body::from("name=Unprotected"))
        .unwrap();
    let resp = app
        .oneshot(create_none)
        .await
        .expect("create org without csrf");
    assert_eq!(
        resp.status(),
        axum::http::StatusCode::FORBIDDEN,
        "a write with no csrf_token field and no HX-CSRF header must be rejected"
    );
}

/// PATCH with a given ETag; returns status, response ETag and JSON body.
async fn patch_with(
    app: &axum::Router,
    token: &str,
    uri: &str,
    etag: &str,
    body: &str,
) -> (axum::http::StatusCode, String, serde_json::Value) {
    let request = bearer_request("PATCH", uri, token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(axum::http::header::IF_MATCH, etag)
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.expect("request runs");
    let status = response.status();
    let etag = response
        .headers()
        .get(axum::http::header::ETAG)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    (status, etag, body_json(response).await)
}

#[tokio::test]
async fn member_patch_without_a_role_keeps_the_role() {
    let db = TestDb::create_and_migrate().await;
    let owner = create_plain_user(&db.pool, "owner", "correct horse battery staple").await;
    let player = create_plain_user(&db.pool, "player", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Partial Org").await;
    add_member(&db.pool, org.id, owner.id, membership::Role::Owner).await;
    let member = add_member(&db.pool, org.id, player.id, membership::Role::Conductor).await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, owner.id);
    let uri = format!("/v1/orgs/{}/members/{}", org.id, member.id);

    let (status, etag, body) = patch_with(
        &app,
        &token,
        &uri,
        &lied::listing::etag_for(member.updated_at),
        r#"{"isPrincipal":true}"#,
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(body["role"], "conductor");
    assert_eq!(body["isPrincipal"], true);

    // Re-sending what is already there writes nothing.
    let (status, again, _) = patch_with(&app, &token, &uri, &etag, r#"{"role":"conductor"}"#).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(again, etag);

    // Narrowing the instruments alone drops the ones no longer played from
    // the principal list instead of refusing over a field not sent.
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM instrument ORDER BY key LIMIT 2")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    let (tpt, flg) = (ids[0], ids[1]);
    let (status, etag, _) = patch_with(
        &app,
        &token,
        &uri,
        &etag,
        &serde_json::json!({ "instrumentIds": [tpt, flg], "principalInstrumentIds": [flg] })
            .to_string(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let (status, _, body) = patch_with(
        &app,
        &token,
        &uri,
        &etag,
        &serde_json::json!({ "instrumentIds": [tpt] }).to_string(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK, "got {body}");
    assert_eq!(body["instrumentIds"], serde_json::json!([tpt]));
    assert_eq!(body["principalInstrumentIds"], serde_json::json!([]));
}

#[tokio::test]
async fn org_patch_is_partial_and_an_empty_one_writes_nothing() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Quiet Org").await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let token = mint_token(&state, admin.id);
    let uri = format!("/v1/orgs/{}", org.id);
    let etag = lied::listing::etag_for(org.updated_at);

    let (status, same, body) = patch_with(&app, &token, &uri, &etag, "{}").await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(same, etag);
    assert_eq!(body["name"], "Quiet Org");

    let (status, _, _) = patch_with(&app, &token, &uri, &etag, r#"{"name":"  "}"#).await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);

    let (status, renamed, body) =
        patch_with(&app, &token, &uri, &etag, r#"{"name":"Loud Org"}"#).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(body["name"], "Loud Org");
    assert_ne!(renamed, etag, "a real change moves the ETag");
}

/// A stale write learns it is stale before any rule is checked against a
/// state it never saw: a stale demotion of the org's only owner reports
/// "nothing written" (→ 412), not "last owner" (→ 409).
#[tokio::test]
async fn a_stale_membership_write_is_stale_before_it_is_the_last_owner() {
    let db = TestDb::create_and_migrate().await;
    let owner = create_plain_user(&db.pool, "owner", "correct horse battery staple").await;
    let org = create_org(&db.pool, "Solo Org").await;
    let m = add_member(&db.pool, org.id, owner.id, membership::Role::Owner).await;
    let stale = Some(lied::listing::version_of(m.updated_at) - 1);
    let demote = membership::MembershipFields {
        role: membership::Role::Musician,
        instrument_ids: &[],
        is_principal: false,
        principal_instrument_ids: &[],
    };

    let updated = membership::update(&db.pool, m.id, stale, demote)
        .await
        .expect("stale is not an error");
    assert!(updated.is_none());
    assert!(!membership::delete(&db.pool, m.id, stale)
        .await
        .expect("stale is not an error"));

    // At the current version the rule still holds.
    let current = Some(lied::listing::version_of(m.updated_at));
    let demote = membership::MembershipFields {
        role: membership::Role::Musician,
        instrument_ids: &[],
        is_principal: false,
        principal_instrument_ids: &[],
    };
    assert!(matches!(
        membership::update(&db.pool, m.id, current, demote).await,
        Err(membership::MembershipError::LastOwner)
    ));
}

/// Two owners acting at once must not leave the org ownerless (#67). Each
/// write touches a *different* membership row, so the ETag guard cannot
/// catch it; the last-owner check and the write have to be one serialized
/// step per organization. Repeated, because a single round can miss the race.
#[tokio::test]
async fn concurrent_demotions_and_removals_keep_an_owner() {
    let db = TestDb::create_and_migrate().await;
    let demote = || membership::MembershipFields {
        role: membership::Role::Musician,
        instrument_ids: &[],
        is_principal: false,
        principal_instrument_ids: &[],
    };
    for round in 0..20 {
        let a = create_plain_user(&db.pool, &format!("a{round}"), "correct horse battery").await;
        let b = create_plain_user(&db.pool, &format!("b{round}"), "correct horse battery").await;
        let org = create_org(&db.pool, &format!("Duo {round}")).await;
        let ma = add_member(&db.pool, org.id, a.id, membership::Role::Owner).await;
        let mb = add_member(&db.pool, org.id, b.id, membership::Role::Owner).await;

        // Alternate the shapes: demote+demote, delete+delete, demote+delete.
        let (first, second) = match round % 3 {
            0 => tokio::join!(
                async {
                    membership::update(&db.pool, mb.id, None, demote())
                        .await
                        .map(|_| ())
                },
                async {
                    membership::update(&db.pool, ma.id, None, demote())
                        .await
                        .map(|_| ())
                },
            ),
            1 => tokio::join!(
                async { membership::delete(&db.pool, mb.id, None).await.map(|_| ()) },
                async { membership::delete(&db.pool, ma.id, None).await.map(|_| ()) },
            ),
            _ => tokio::join!(
                async {
                    membership::update(&db.pool, mb.id, None, demote())
                        .await
                        .map(|_| ())
                },
                async { membership::delete(&db.pool, ma.id, None).await.map(|_| ()) },
            ),
        };
        let results = [first, second];
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "round {round}: exactly one write lands: {results:?}"
        );
        assert!(
            results
                .iter()
                .any(|r| matches!(r, Err(membership::MembershipError::LastOwner))),
            "round {round}: the other is refused as last owner: {results:?}"
        );
        let owners: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM membership WHERE organization_id = $1 AND role = 'owner'",
        )
        .bind(org.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(owners, 1, "round {round}: the org keeps an owner");
    }
}

async fn get_me(
    app: &axum::Router,
    request: axum::http::request::Builder,
) -> axum::response::Response {
    app.clone()
        .oneshot(request.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap()
}

/// `GET /v1/me` (#97): the caller and every membership, with its org and
/// role, the same through a bearer token and through the console's session
/// cookie.
#[tokio::test]
async fn me_returns_the_caller_and_their_memberships() {
    let db = TestDb::create_and_migrate().await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let anna = create_plain_user(&db.pool, "anna", "correct horse battery staple").await;
    let band = create_org(&db.pool, "Stadtkapelle").await;
    let choir = create_org(&db.pool, "Abendchor").await;
    let in_band = add_member(&db.pool, band.id, anna.id, membership::Role::Owner).await;
    add_member(&db.pool, choir.id, anna.id, membership::Role::Musician).await;
    // Someone else's membership must not leak into Anna's answer.
    let other = create_plain_user(&db.pool, "bert", "correct horse battery staple").await;
    add_member(&db.pool, band.id, other.id, membership::Role::Archivist).await;

    let token = mint_token(&state, anna.id);
    let response = get_me(&app, bearer_request("GET", "/v1/me", &token)).await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let bearer_body = body_json(response).await;

    assert_eq!(bearer_body["user"]["id"], anna.id.to_string());
    assert_eq!(bearer_body["user"]["username"], "anna");
    assert_eq!(bearer_body["user"]["isSystemAdmin"], false);
    assert!(bearer_body["user"].get("passwordHash").is_none());
    let memberships = bearer_body["memberships"].as_array().unwrap();
    assert_eq!(memberships.len(), 2, "{bearer_body}");
    // Ordered by organization name.
    assert_eq!(memberships[0]["organization"]["name"], "Abendchor");
    assert_eq!(memberships[0]["role"], "musician");
    assert_eq!(memberships[1]["organization"]["id"], band.id.to_string());
    assert_eq!(memberships[1]["organization"]["slug"], band.slug);
    assert_eq!(memberships[1]["role"], "owner");
    assert_eq!(memberships[1]["id"], in_band.id.to_string());
    assert_eq!(memberships[1]["isPrincipal"], false);
    assert_eq!(memberships[1]["instrumentIds"], serde_json::json!([]));

    let (session, csrf) = admin_login(&app, "anna", "correct horse battery staple").await;
    let cookie = axum::http::Request::builder()
        .method("GET")
        .uri("/v1/me")
        .header(
            axum::http::header::COOKIE,
            format!("lied_session={session}; lied_csrf={csrf}"),
        );
    let response = get_me(&app, cookie).await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(
        body_json(response).await,
        bearer_body,
        "cookie and bearer agree"
    );
}

/// A system admin without memberships gets an empty list and the flag set.
#[tokio::test]
async fn me_reports_a_system_admin_without_memberships() {
    let db = TestDb::create_and_migrate().await;
    let (app, state) = build_test_app(db.pool.clone()).await;
    let admin = bootstrap_admin(&db.pool, "root", "correct horse battery staple").await;

    let token = mint_token(&state, admin.id);
    let response = get_me(&app, bearer_request("GET", "/v1/me", &token)).await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["user"]["isSystemAdmin"], true);
    assert_eq!(body["memberships"], serde_json::json!([]));
}

#[tokio::test]
async fn me_without_credentials_is_401() {
    let db = TestDb::create_and_migrate().await;
    let (app, _state) = build_test_app(db.pool.clone()).await;
    let response = get_me(
        &app,
        axum::http::Request::builder().method("GET").uri("/v1/me"),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .unwrap(),
        "application/problem+json"
    );
}

// ---------------------------------------------------------------------------
// #124: who sees which organizations, and the token `org` claim.
// ---------------------------------------------------------------------------

/// Give `user_id` a live part assignment in `org_id` without a membership
/// (a guest): an arrangement, a voice, a collection with the piece, and the
/// assignment. Returns the collection id, whose soft delete ends the access.
async fn assign_guest(pool: &PgPool, org_id: Uuid, user_id: Uuid) -> Uuid {
    let (arr, voice, coll, item) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    sqlx::query(
        "INSERT INTO arrangement (id, organization_id, title, slug, status)
         VALUES ($1, $2, 'Piece', $3, 'active')",
    )
    .bind(arr)
    .bind(org_id)
    .bind(format!("piece-{}", arr.simple()))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO voice (id, arrangement_id, name, slug) VALUES ($1, $2, 'Flute', 'flute')",
    )
    .bind(voice)
    .bind(arr)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO collection (id, organization_id, name, slug, type)
         VALUES ($1, $2, 'Gig', $3, 'program')",
    )
    .bind(coll)
    .bind(org_id)
    .bind(format!("gig-{}", coll.simple()))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO collection_item (id, collection_id, arrangement_id, position, label)
         VALUES ($1, $2, $3, 1, '1')",
    )
    .bind(item)
    .bind(coll)
    .bind(arr)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO part_assignment (id, collection_item_id, user_id, voice_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(Uuid::now_v7())
    .bind(item)
    .bind(user_id)
    .bind(voice)
    .execute(pool)
    .await
    .unwrap();
    coll
}

/// `(status, names)` of `GET /v1/orgs` as `token`.
async fn listed_org_names(app: &axum::Router, token: &str) -> (u16, Vec<String>) {
    let request = bearer_request("GET", "/v1/orgs?sort=name", token)
        .body(axum::body::Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let json = body_json(response).await;
    assert_eq!(
        json["total"].as_u64().unwrap() as usize,
        json["items"].as_array().unwrap().len(),
        "the total counts only the visible orgs"
    );
    let names = json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["name"].as_str().unwrap().to_string())
        .collect();
    (status, names)
}

async fn get_org_status(app: &axum::Router, token: &str, org_id: Uuid) -> u16 {
    let request = bearer_request("GET", &format!("/v1/orgs/{org_id}"), token)
        .body(axum::body::Body::empty())
        .unwrap();
    app.clone()
        .oneshot(request)
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// An organization is visible to those who reach it: its members, a guest
/// with a live assignment there, and a system admin, who sees every one.
/// Anyone else gets `403` on it whether or not it exists, as on every other
/// org-scoped route, and it is not in their list.
#[tokio::test]
async fn organizations_are_visible_only_to_those_who_reach_them() {
    let db = TestDb::create_and_migrate().await;
    let admin = bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let alpha = create_org(&db.pool, "Alpha").await;
    let beta = create_org(&db.pool, "Beta").await;
    let member = create_plain_user(&db.pool, "member", "pw-member-123456").await;
    add_member(&db.pool, alpha.id, member.id, membership::Role::Musician).await;
    let guest = create_plain_user(&db.pool, "guest", "pw-guest-1234567").await;
    let gig = assign_guest(&db.pool, beta.id, guest.id).await;
    let outsider = create_plain_user(&db.pool, "outsider", "pw-outsider-12345").await;

    let (app, state) = build_test_app(db.pool.clone()).await;
    let admin_t = mint_token(&state, admin.id);
    let member_t = mint_token(&state, member.id);
    let guest_t = mint_token(&state, guest.id);
    let outsider_t = mint_token(&state, outsider.id);
    let missing = Uuid::now_v7();
    let names = |list: &[&str]| -> Vec<String> { list.iter().map(|s| s.to_string()).collect() };

    assert_eq!(
        listed_org_names(&app, &admin_t).await,
        (200, names(&["Alpha", "Beta"]))
    );
    assert_eq!(
        listed_org_names(&app, &member_t).await,
        (200, names(&["Alpha"]))
    );
    assert_eq!(
        listed_org_names(&app, &guest_t).await,
        (200, names(&["Beta"]))
    );
    assert_eq!(listed_org_names(&app, &outsider_t).await, (200, names(&[])));

    assert_eq!(get_org_status(&app, &member_t, alpha.id).await, 200);
    assert_eq!(get_org_status(&app, &member_t, beta.id).await, 403);
    assert_eq!(get_org_status(&app, &member_t, missing).await, 403);
    assert_eq!(get_org_status(&app, &guest_t, beta.id).await, 200);
    assert_eq!(get_org_status(&app, &guest_t, alpha.id).await, 403);
    assert_eq!(get_org_status(&app, &outsider_t, alpha.id).await, 403);
    assert_eq!(get_org_status(&app, &admin_t, beta.id).await, 200);
    assert_eq!(get_org_status(&app, &admin_t, missing).await, 404);

    // The guest's reach ends with the assignment's liveness.
    sqlx::query("UPDATE collection SET deleted_at = now() WHERE id = $1")
        .bind(gig)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(listed_org_names(&app, &guest_t).await, (200, names(&[])));
    assert_eq!(get_org_status(&app, &guest_t, beta.id).await, 403);
}

async fn mint_with_org(app: &axum::Router, username: &str, password: &str, org: Uuid) -> u16 {
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/tokens")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(
            serde_json::json!({ "username": username, "password": password, "org": org })
                .to_string(),
        ))
        .unwrap();
    app.clone()
        .oneshot(with_peer_ip(request))
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// The token's `org` claim must name an org the caller is a member of (a
/// system admin may name any), so nobody can attribute audit rows to an org
/// they are not in. A refusal is `403`, existing org or not, and mints
/// nothing.
#[tokio::test]
async fn a_token_names_only_an_org_the_caller_is_a_member_of() {
    let db = TestDb::create_and_migrate().await;
    bootstrap_admin(&db.pool, "admin", "correct horse battery staple").await;
    let alpha = create_org(&db.pool, "Alpha").await;
    let beta = create_org(&db.pool, "Beta").await;
    let member = create_plain_user(&db.pool, "member", "pw-member-123456").await;
    add_member(&db.pool, alpha.id, member.id, membership::Role::Musician).await;

    let (app, _state) = build_test_app(db.pool.clone()).await;
    let pw = "pw-member-123456";

    assert_eq!(mint_with_org(&app, "member", pw, alpha.id).await, 200);
    assert_eq!(mint_with_org(&app, "member", pw, beta.id).await, 403);
    assert_eq!(mint_with_org(&app, "member", pw, Uuid::now_v7()).await, 403);
    assert_eq!(
        mint_with_org(&app, "admin", "correct horse battery staple", beta.id).await,
        200
    );

    let minted_for_beta: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE action = 'auth.token_minted' AND org_id = $1",
    )
    .bind(beta.id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        minted_for_beta, 1,
        "only the admin's mint is attributed to Beta"
    );
}
